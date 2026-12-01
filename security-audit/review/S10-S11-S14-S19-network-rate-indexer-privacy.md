# S10 networks/RPC, S11 rate, S14 brief (eligibility, privacy), S19 chain indexer — DEFENSIVE REVIEW (code reading only; nothing in this file was executed as an attack)

> **REVIEW-ONLY.** Every item below comes from reading code and docs at 1933a46f. None was
> demonstrated by a test. Treat each as a lead to confirm, not a confirmed finding.

## Red-team procedure (review mode)
Target/scope: in: `policy-engine/engine/src/cast.rs`, `config.rs`, `ens.rs`, `daemon/net.rs`, `rates.rs`, `tokens.rs`, `daemon/indexer.rs`, `daemon/graphql.rs`, `daemon/activity.rs`, `daemon/mod.rs` (`refresh_chain`, `read`), `batch/chain.rs`, `proto/src/lib.rs` (`loopback`), `pipeline/core/security/vault.py` (`CloudMasker`), its call sites (`pllm/planner.py`, `qllm/extractor.py`, `core/models.py`), contracts' public calldata (`BatchPayer.sol`, `MandateLib.sol`). out: signing internals (S8), sockets/host/extension (S5-S7, S16-S18), logs (S12/S13). goal: check network pinning, rate reads, indexer trust and privacy against the docs, and answer the brief's eligibility and privacy questions. authorization: authorized audit of our own repo, local sandbox only; nothing executed, no outside service contacted.
Threat model: actors: a lying or compromised RPC provider (preset, user-added, or `POLICY_RPC_URL`); a lying or compromised chain indexer (default third-party host); any Sepolia/Ephemery user (can deploy tokens, send transfers, move testnet pools); a remote model provider (sees whatever the masker lets through); a local program that can write the daemon user's home (`~/.curlrc`) or bind a loopback port; the operator misconfiguring env vars. Goals: move the wallet off the pinned networks, mislead the user's reads (balances, ENS, rates, history), obtain the indexer token, learn private data. From THREAT-MODEL B5, B10, B12, B22, B23.
Attack surface: `cast::network` / `connect` (`cast.rs:78-100`) and `Ctx::request` (`daemon/net.rs:88-93`) for every request; `cast::check` (`cast.rs:103-123`) on `rpc_add`/`rpc_use`/`network use`; `preflight` (`cast.rs:205-217`); `ens::resolve` (`ens.rs:93-124`); `rates::quote` (`rates.rs:362-379`) via the `rate` read (`daemon/mod.rs:617-630`); `indexer::Http::from_env`/`post` (`daemon/indexer.rs:110-208`); `activity::sync` chain-id check (`activity.rs:449-463`) and `activity::transfer` parsing (`activity.rs:140-235`); `refresh_chain` (`daemon/mod.rs:559-605`); `CloudMasker` (`vault.py:79-129`) on every remote call (`models.py:200`). Trust boundaries: B5, B10, B12, B22, B23 (checklists/stride.md).

## Review items

### DR-NET-1: The chain ID is not checked "before every send": batch, recurring, deposit, executor and speed-up sends, and every read, use an unchecked provider
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high (code path); medium (consequence)
- Severity if confirmed: low
- Control or rule: ARCHITECTURE.md:297 "A provider's `eth_chainId` must be in its pin's range when it is added (`rpc_add`), when it is switched to (`rpc_use`, `network_use`) and before every send (preflight, `batch::chain`)"; ARCHITECTURE.md:306 "The chain ID is checked before every send"; `daemon/net.rs:4-5` "checked against the pin when it is added, when it is switched to, and before every send".
- Code evidence: `batch/chain.rs:92` `pub fn check_chain(&self)` has one caller, `batch/calibrate.rs:149`. The only other check is `cast::preflight` (`cast.rs:206-217`), called only from `daemon/pay.rs:64`. Sends built with `cast::mktx_call` in `daemon/batch.rs:372`, `daemon/recurring.rs:577,603,955`, `daemon/autopay.rs:384,758,885,1050`, `daemon/watch.rs:394` run no chain-ID check. For a fixed pin `cast::connect` (`cast.rs:90-91`) takes the ID from the pin without asking the provider, and `main.rs:65` `cast::network(&network)` with `POLICY_RPC_URL` (`cast.rs:80-84`) is never checked at startup (only `rpc use startup` would check it, `net.rs:183`).
- Why it fails: the doc names `batch::chain` as a send-time check, but nothing on the send paths calls it. The startup provider is never checked, so until a single `pay` reaches preflight, every read (balances, nonces, gas price, `has_code`, receipts, ENS, `rate`) goes to whatever chain `POLICY_RPC_URL` points at.
- Consequence if confirmed: no value moves off the pins: `mktx_call` signs with `--chain <pinned id>` (`cast.rs:503-504`), so a tx signed for 11155111 is invalid on mainnet. The realistic harm is wrong reads: with a mainnet (or other) URL in `POLICY_RPC_URL`, an ENS name resolves through mainnet ENS (`ens.rs:93` checks `net.chain_id`, which is the pin's constant, not the provider's) and `directory` saves that address as a payee for good (D106); batch/recurring nonces and receipts come from another chain, so runs fail or are recorded from a foreign receipt (INADEQUACIES 60).
- Already documented?: partly. INADEQUACIES 6 and 64 (RPC reads trusted); not that the send-time check is missing outside `pay`, nor that the startup URL is never checked. Doc contradiction with ARCHITECTURE.md:297/306.
- Test that would confirm it: sandbox daemon `--network sepolia` with `POLICY_RPC_URL` pointing at a local anvil started with `--chain-id 1`; (a) `directory` add of an ENS payee with a stub ENS registry on that anvil: expect `bad_rpc`, observe the save; (b) a two-payee batch: expect a chain-ID refusal before `cast mktx`, observe the recording proxy (`harness/proxies.py`) shows `eth_sendRawTransaction` attempted with no `eth_chainId` first.
- Minimal fix: call `cast::check` in `cast::network` for the startup URL, and `Chain::check_chain()` (or `preflight`'s check) at the start of every send path (`batch`, `recurring`, `autopay`, `watch`) and before `ens::resolve`; or check once per `Ctx::request` for fixed pins too.

### DR-NET-2: Ephemery's chain ID is re-read from the provider on every request, and preflight compares it with itself
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high (code path); low (consequence beyond INADEQUACIES 56)
- Severity if confirmed: low
- Control or rule: ARCHITECTURE.md:297 (chain-ID checks); INADEQUACIES 56 "The pinned range accepts iterations 165 to 999, so any chain claiming an ID in it is taken for Ephemery"; THREAT-MODEL B10 lead 2.
- Code evidence: `daemon/net.rs:88-91` `let net = resolve(&self.net, &data, active(...))` on every request → `cast.rs:93` `check(pin, &url)?` (any ID in `EPHEMERY_BASE + 165..=EPHEMERY_BASE + 999`, `cast.rs:44`); `cast.rs:210` `if chain != net.chain_id` compares the provider's answer with the provider's previous answer.
- Why it fails: for Ephemery the "pin" is a range of 835 IDs, and the ID used for signing, weekly caps (`store.rs:283-289`, per chain ID), pending payments and `served()` (`net.rs:128-156`) is whatever the provider said at the start of this request. INADEQUACIES 56 frames the ID change as happening at a reset; the code accepts it per request.
- Consequence if confirmed: a lying or flapping Ephemery provider (two presets are third parties, `cast.rs:46-47`) makes a payment be signed for an ID the real chain rejects; it is reserved in the ledger under that ID, counts against that ID's (fresh) weekly cap, and stays pending once the ID is no longer served (`net.rs:149`), needing a store edit (INADEQUACIES 56). No funds move to the wrong place: a tx signed for a wrong ID is invalid on the real chain, so the weekly-cap "reset" (THREAT-MODEL lead 22) has no value-moving use.
- Already documented?: INADEQUACIES 56 (mostly); not the per-request re-read.
- Test that would confirm it: two sandbox anvils with chain IDs 39438166 and 39438167 behind a recording proxy that switches upstream between requests, configured as the `ephemery` provider; pay twice; check `store.json` ledger chain IDs and that the second payment stays pending.
- Minimal fix: remember the Ephemery ID at `network use`/`rpc use` (store it) and refuse a request whose provider reports a different one until the user re-confirms the network; check the iteration against ephemery.dev genesis time (INADEQUACIES 56 fix).

### DR-RATE-1: The rate's only sanity check is the cross-tier spread, which is skipped when one tier is liquid and can be defeated by anyone on Sepolia; a future swap inherits it
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high (code path); medium (consequence)
- Severity if confirmed: low (today, display only); medium for a swap built on it
- Control or rule: D143 "Why: ... a rate the engine produced is one it can trust"; D143 "If any other liquid tier's output is more than 5% ... the quote is `refused`: one skewed pool fails closed"; R-RT-008, R-RT-009.
- Code evidence: `rates.rs:233-240` `found.sort_by(liquidity desc)`; `rates.rs:241` `for t in &found[1..]` (empty when only one tier has a pool with liquidity, so no comparison runs); `rates.rs:150-155` `liquidity()(uint128)` is the pool's in-range liquidity at the current tick; `rates.rs:362-379` the venue is chosen by `net.chain_id` (the pin's constant, DR-NET-1), and the cache key `rates.rs:390` is `(chain_id, base, quote, amount)` with no provider.
- Why it fails: "most liquidity wins" measures active liquidity, which a pool user can raise by placing a concentrated position at a skewed price; Sepolia test tokens are free, so moving all three ETH/USDC tiers together keeps them within 5 % of each other. A pair with a single liquid tier is never cross-checked. A lying provider controls every number. The doc's "can trust" is stronger than the code gives.
- Consequence if confirmed: today a wrong `effective_rate` is shown (and cached 15 s for every client, including after a provider switch); it does not feed amounts or caps. For the planned swap (I47), a minimum-output guard derived from this quote would accept a manipulated price.
- Already documented?: partly: D143 says testnet pools can be skewed and the rate is indicative; I47 asks for a minimum-output guard. Not the single-tier bypass, the active-liquidity manipulation, or the provider-independent cache key.
- Test that would confirm it: anvil `--chain-id 11155111` with stub factory/pool/quoter code at the `tokens.rs` addresses (`anvil_setCode`, harness `quoter.py`): one tier only, quoting 100x the normal output → expect `refused`, observe `ok`; three tiers all skewed by the same factor → observe `ok`.
- Minimal fix: require at least two liquid tiers or an independent reference (a TWAP from `observe()` on the winning pool, or a fixed sanity band for ETH/USDC) before answering; for a swap, require TWAP agreement and a user-set slippage; key the cache by provider URL too.

### DR-IDX-1: `curl` reads the daemon user's `~/.curlrc` and proxy environment, which can redirect or record the Cloudflare token
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high (curl behaviour: `.curlrc` is read unless `-q`/`--disable` is the first argument); low (realistic attacker)
- Severity if confirmed: low
- Control or rule: R-IX-013 "The Cloudflare Access token comes only from the daemon's environment ..., goes to `curl` on stdin, and is never logged"; `indexer.rs:7-8` "so they never show in `ps`, and no error repeats them".
- Code evidence: `daemon/indexer.rs:163-180` `Command::new("curl").args(["-sS", "--max-time", ..., "--config", "-"])`: no `-q` first, and `Command` inherits the daemon's whole environment (`HOME`, `CURL_HOME`, `https_proxy`, `ALL_PROXY`, `SSLKEYLOGFILE`).
- Why it fails: a `.curlrc` (or `CURL_HOME`) in the daemon user's home can add `trace-ascii = file` (writes the `CF-Access-Client-*` headers to disk), `proxy` + `insecure` (a TLS-intercepting proxy reads them), `header` lines, or `location` (follow redirects, contradicting R-IX-015). A curl built with SSLKEYLOGFILE support logs TLS keys from the env variable.
- Consequence if confirmed: the team's indexer token is written to a file or seen by a proxy. Under systemd the engine user's home is not writable by the human, and in dev/demo the same user can already read `/proc/<pid>/environ`, so this mostly matters for an accidental corporate-proxy `.curlrc` or a shared engine-user home.
- Already documented?: no (THREAT-MODEL B22 lead 2 raised it).
- Test that would confirm it: sandbox `HOME` with `.curlrc` holding `trace-ascii = <sandbox>/t.log`; daemon with fake `CF_ID`/`CF_SECRET` canaries and `POLICY_INDEXER_URL` at the harness `FakeIndexer` (https with a self-signed cert plus `insecure` in `.curlrc`, or loopback http); trigger `activity`; grep the trace for the canary.
- Minimal fix: pass `-q` as the very first argument, clear the env for curl (`env_clear()` then set `PATH` only), and add `--noproxy '*'` unless a proxy is configured explicitly; or use an in-process HTTP client.

### DR-IDX-2: The access token is sent in clear to a loopback indexer URL whenever `CF_ID`/`CF_SECRET` are set
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: low
- Control or rule: R-IX-014 "must be https, or plain http to a loopback host (which needs no token) ... so access headers never go out in clear"; `indexer.rs:10-11` "On the indexer's own host (`http://127.0.0.1:9301`) no token is needed".
- Code evidence: `daemon/indexer.rs:123-128` `match (token_any(..)?, token_any(..)?) { (Some(id), Some(secret)) => Some((id, secret)), (None, None) if local => None, ... }`: a loopback URL with the token set keeps the token; `indexer.rs:140-146` then writes both headers for a `http://127.0.0.1:...` URL.
- Why it fails: the token is not needed on loopback, yet it is sent over plain HTTP to whatever process listens on that port. On a shared machine any local user can bind 127.0.0.1:9301 when the real indexer isn't running.
- Consequence if confirmed: the Cloudflare Access service token reaches another local user's listener, who can then query the third-party indexer as the team.
- Already documented?: no.
- Test that would confirm it: harness `FakeIndexer` on loopback that records request headers; daemon env with canary `CF_ID`/`CF_SECRET` and `POLICY_INDEXER_URL=http://127.0.0.1:<port>/`; trigger `activity` on the sandbox Ephemery anvil; assert no `CF-Access-Client-Secret` header arrives.
- Minimal fix: in `Http::from_env`, return `token: None` whenever `local` is true.

### DR-IDX-3: An attacker's token named `USDC` (or any pinned symbol) is shown as "5 USDC" and counted as USDC in `insight`
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high
- Severity if confirmed: low
- Control or rule: D154 "A token called ETH: ... anyone can deploy such a token and send it to the user"; R-IX-028; INADEQUACIES 77 (indexer rows are a misleading read at worst).
- Code evidence: `daemon/activity.rs:221-227` keeps any indexer `symbol` of up to 11 ASCII alphanumerics and drops only `ETH`; `activity.rs:298-299` `Some(d @ 0..=18) => format!("{} {}", fmt_units(v, d as usize), r.asset)` prints amount and symbol without the token address; `activity.rs:319` "Received {amt} from {who} into {w}".
- Why it fails: the D154 fix treats only `ETH` as a spoofable name. Any Ephemery user can deploy a token whose `symbol()` is `USDC`, `WETH` or `DAI` and send it to the user's wallet; the indexer reports that symbol and the history, `activity` summary and extension rows read "Received 1000 USDC", and SQL `asset = 'USDC'` sums it.
- Consequence if confirmed: wrong history and `insight` answers the user may act on (believes they were paid in USDC). No send, cap or request uses it (R-IX-039; requests are ETH-only).
- Already documented?: no (D154 covers ETH only).
- Test that would confirm it: harness `FakeIndexer` returning a token transfer `{symbol: "USDC", decimals: 6, token: <random address>, value: 1000000000}` to a wallet; run `activity` and `insight` "sum of USDC received"; expect the row to name the token address, observe "1000 USDC".
- Minimal fix: show a token's symbol only when its address is a pinned token for that chain (`tokens.rs`); otherwise print "units of <symbol?> (<address>)" as for a missing decimals.

### DR-PRIV-1: `CloudMasker` lets ENS names, unsaved people's names, tags and every name inside documents reach a remote model in clear
- Evidence level: REVIEW-ONLY (not executed)
- Confidence: high (code path)
- Severity if confirmed: medium (private data to an external party, only after the user chose a remote model)
- Control or rule: pipeline DECISIONS.md:27 "Each role masks its cloud input (names, addresses, PII to tokens) and maps tokens back"; DECISIONS.md:298 "Every remote call is masked"; brief: "shares personal or Ethereum wallet information only within the limits the user has set".
- Code evidence: `pllm/planner.py:125` `CloudMasker(wallet_names=ctx.wallets, payee_names=[p["name"] for p in ctx.payees])`: only saved names; `qllm/extractor.py:249-250` `invoke_json("qllm", ..., masker=CloudMasker(mask_addresses=True))`: no names at all for document chunks; `core/models.py:200` `(masker or CloudMasker())` (PII-only default); `vault.py:111-118` `mask` replaces full 40-hex addresses (when asked), e-mail, phone patterns and the given names only. No rule for `*.eth` names, partial addresses (`0x1234…abcd`) in documents, tag names in the planner's context block (`planner.py:120` `ctx.block()`), or amounts.
- Why it fails: "names" in the decision means saved names. A prompt "pay my landlord John Smith at johnsmith.eth 0.4 ETH for rent" sends "John Smith", "johnsmith.eth", "rent" and the amount to the remote P-LLM. An invoice sent to a remote Q-LLM keeps every person's and company's name, including saved payees' names (the Q-LLM masker gets none), and partial or non-hex identifiers.
- Consequence if confirmed: the remote provider (Groq, OpenAI, OpenRouter, custom) links a real person/ENS name, a purpose and an amount to the user's account/IP; ENS names map directly to on-chain addresses, undoing the address masking.
- Already documented?: no (pipeline INADEQUACIES has no masking-coverage entry; policy-engine INADEQUACIES 73 covers only RPC URLs with keys).
- Test that would confirm it: pipeline unit test with `Gateway` pointed at a local stub OpenAI-compatible server (recording proxy) as the `remote` P-LLM and Q-LLM; send the prompt above and attach an invoice naming a saved payee; assert the recorded request bodies contain none of the names or `.eth` strings (expected to fail).
- Minimal fix: pass saved wallet/payee names (and their ENS) to the Q-LLM masker too; add an ENS rule (`[a-z0-9-.]+\.eth` → `<ENS_n>`); mask tag names in the context block; document what still goes out (unsaved names, amounts) and show it in the consent prompt.

## Controls that look sound on reading (REVIEW-ONLY)
| Control | Code evidence | Why it looks sound |
|---|---|---|
| No path to mainnet or an unpinned network | `cast.rs:36-75` four `PINS`, `pin()` refuses other names; `store.rs` `validate` refuses unpinned `rpcs`/`active` (test `net.rs:453-479`); `mktx_call --chain net.chain_id` (`cast.rs:503`) | Every network name goes through `pin()`; chain IDs are constants or Ephemery's range 39438165-39438999, which excludes 1; signatures carry the pinned ID (EIP-155), so a mainnet provider can't make a valid mainnet tx |
| Provider URL secrets kept out of argv and messages | `cast.rs:295` URL via `ETH_RPC_URL`; `rpc_url` errors never echo (`cast.rs:127-136`); `scrub`/`redact` (`cast.rs:327-347`) on every `cast` failure (`cast.rs:313`, `batch/chain.rs:83`); confirm shows `redact(url)` (`net.rs:251`) | Path, query and userinfo removed in every message seen; `Rpc` Debug hides the URL (`net.rs:439-449`) |
| `rpc add` needs the policy password before the URL is contacted | `net.rs:252-253` | No client makes the daemon call a new URL without the password |
| ENS: Sepolia only, ASCII `.eth`, reverse check line engine-written | `ens.rs:20-43`, `ens.rs:93-99`, `ens.rs:108-115` | No Unicode look-alike reaches the card; reverse name re-validated (provider trust: INADEQUACIES 64) |
| Rate: pinned addresses and decimals; exact integer math; refusals | `tokens.rs:56-87` (Uniswap V3 Sepolia factory `0x0227…dC1c`, QuoterV2 `0xEd1f…2FB3`, WETH `0xfFf9…6B14`, Circle USDC `0x1c7D…7238`); `rates.rs:262-283` U512, truncation; `parse_amount` refuses excess decimals (`rates.rs:287-300`); zero refused by `input::eth` (`input/mod.rs:275`) and zero outputs filtered (`rates.rs:206`) so no division by zero | Nothing from a request or provider picks an address; USDT disabled; `rate` is the only caller of `rates::quote` (`daemon/mod.rs:623`) |
| Indexer transport limits | `indexer.rs:163-180` no `-L`, `--max-time 20`, `--max-filesize 8 MiB`, `--proto =https` unless loopback; `indexer.rs:193-195` read capped; `check_http` 200+JSON only (`indexer.rs:238-249`); URL rules + `loopback()` refuses userinfo (`proto/src/lib.rs:49-80`) | Matches R-IX-014/015; token values limited to `[A-Za-z0-9._-]` (`indexer.rs:96-103`) so they can't break the curl config |
| Indexer data typed before storage | `activity.rs:150-235`: hashes, addresses parsed; symbols ASCII alnum ≤ 11, not `ETH`; decimals ≤ 18; NFT skipped; GraphQL uses variables (`graphql.rs:61-62`) and fails on any `errors` (`graphql.rs:92-106`) | No free indexer text reaches SQLite, the TUI or the extension except the symbol (DR-IDX-3) and error messages |
| Indexer chain-ID check and bounded sync | `activity.rs:449-463`; `refresh_chain` 3 s wait, one sync, 60 s back-off (`daemon/mod.rs:559-614`); 5000 per wallet (`activity.rs:34`) | A stale or wrong-chain indexer is refused; a slow one can't hold a read |
| Indexer never sends, settles or counts caps | `activity.rs:6` "Nothing is marked paid"; `rates`/`activity` only reached from `read()` (`daemon/mod.rs:617-680`) | R-IX-006/035/039 hold on reading |
| Request results never go back to a model | `daemon/mod.rs:263-274` `recent{results:true}` → `unsupported` "only once inference is local or billed through zkAPI" | The engine keeps engine-produced results (balances, history) out of the model path |
| Classifier never downloads at run time | `pipeline/injection/classifier.py:64-65` `local_files_only=True`; download only in `injection/download.py` (setup) | Hugging Face is contacted once at setup |
| `offchain/rates.py` (Uniswap Trading API) is dead code | only `offchain/tests/test_rates.py` imports it (grep over .py/.rs/.js/.sh) | Nothing in the running system calls it: N/A |

## Known limits checked by reading
| Doc id | Still present (by reading) | Evidence | Worse than documented? |
|---|---|---|---|
| PE INADEQUACIES 6 (RPC reads trusted) | yes | `cast.rs:219-260`, `cast::receipt` | Startup URL never checked at all (DR-NET-1) |
| PE INADEQUACIES 56 (Ephemery range/reset) | yes | `cast.rs:44`, `net.rs:88-91` | ID re-read per request (DR-NET-2) |
| PE INADEQUACIES 60 (receipts trusted) | yes | `cast.rs:380-407` | no |
| PE INADEQUACIES 63 (ASCII `.eth` only) | yes | `ens.rs:20-43` | no |
| PE INADEQUACIES 64 (ENS trusts provider, saved name never re-checked) | yes | `ens.rs:100-115`; `config.rs:46-49` "a link never looks a name up" | yes in one case: on an unchecked startup provider the lookup may be another chain's ENS (DR-NET-1) |
| PE INADEQUACIES 66 (pipeline network by port) | yes (S16-S18 observation: Landlock ABI 7 enforced) | pipeline sandbox, not re-read here | no |
| PE INADEQUACIES 73 (RPC URL with key to the model) | yes | `vault.py` has no URL rule | no |
| PE INADEQUACIES 77 (indexer trusted) | yes | `activity.rs:449-463` checks only the indexer's own chain ID | yes: spoofed token symbols (DR-IDX-3); "reads filter by the active chain ID" is false for insight/SQL (tested B-L7-4) |
| PE INADEQUACIES 78 (indexer learns all wallet addresses) | yes | `daemon/mod.rs:585-588` all `payers` each sync; default `indexer.rs:29`, `graphql.rs` default same host | no |
| PE INADEQUACIES 79 (GraphQL backend partial) | yes | `graphql.rs:80-85` | no |
| THREAT-MODEL B23 lead "rate allowed with reads off" | by design (D143) | `daemon/mod.rs:418-420` | no: a rate carries no user data |

## Privacy flow table (checklists/privacy.md)
| Party | When it is contacted | Sees | Needed? | Control that limits it | Verdict | Evidence |
|---|---|---|---|---|---|---|
| Local Ollama | every P-LLM/Q-LLM/router turn with a local model | full prompt, document text (addresses as `<ADDR_n>` after ingest), saved names, context block | yes, it is the model | `local.host` must be loopback (pipeline DECISIONS.md:298); Landlock port | PASS-R (stays on the machine; Ollama has no auth, THREAT-MODEL B4) | `core/models.py:200` no mask for local |
| Remote model (Groq, OpenAI, OpenRouter, `custom`; TUI and extension) | only when the user picked a remote role/fallback | masked prompt (saved names, full addresses, e-mail, phone → tokens); in clear: ENS names, unsaved names, tags, amounts, document names, user's IP, API key, timing | optional | `CloudMasker`, consent per role (not re-read), OpenRouter `data_collection: deny` | FAIL-R DR-PRIV-1 | `planner.py:125`, `extractor.py:250`, `vault.py:111-118` |
| RPC provider (presets and user-added) | every request (Ephemery: `eth_chainId` each request), sends, background passes every 5 min | user's IP, every wallet and payee address read, balances, signed txs before broadcast, timing, ENS names looked up | yes for chain access; which provider is the user's choice | presets are third-party public RPCs (`cast.rs:40-58`); user may add own or use anvil; key redaction | PASS-R (inherent; NET.2) | `cast.rs:290-298`, `net.rs:225-268` |
| ENS resolution (through RPC) | `directory` add / pay by `.eth` name on Sepolia | the name and resolved address, linked to the user's IP | optional (user typed a name) | Sepolia only; saved address never re-resolved | PASS-R | `ens.rs:93-124` |
| Web pages fetched by the web reader | only when the user asks to read a URL | IP, user agent, which page (invoice/merchant), timing; DNS resolver sees the host | optional | reader runs in the pipeline sandbox; links on the page never followed (pipeline DECISIONS.md:241) | PASS-R with NET.1 caveat | pipeline DECISIONS.md:241 |
| Hugging Face (classifier download) | setup only | IP, model name | at setup only | `local_files_only=True` at run time | PASS-R | `injection/classifier.py:64-65`, `injection/download.py:32` |
| Uniswap Trading API (`offchain/rates.py`) | never | nothing | no | not called by anything | N/A (dead code) | grep: only `offchain/tests/test_rates.py` imports it |
| Uniswap QuoterV2 on Sepolia via RPC (`rate`) | each `rate` read not served from the 15 s cache | pair and amount quoted (no wallet address: `cast call` has no `--from`) to the Sepolia provider | optional | pinned addresses, read-only `eth_call` | PASS-R | `rates.rs:142-182` |
| Chain indexer (default third-party host, JSON-RPC/GraphQL, Cloudflare Access) | `activity`, and history/insight/`query log`/`query sql` on Ephemery when a token (or loopback URL) is set, at most every 30 s per wallet | every wallet address, user's IP, timing, the CF token | optional (Ephemery history of transfers not made by the wallet) | opt-in by env token; https; local indexer possible; no send/settle use | FAIL-R DR-IDX-1, DR-IDX-2 for the token; privacy as INADEQUACIES 78 | `daemon/mod.rs:559-605`, `indexer.rs:110-208` |
| Chrome (`chrome.storage.local`, other extensions, profile) | extension use | saved chats, settings (S16 scope) | optional front end | not re-read here | UNDECIDED-R (S16-S18 review) | — |
| Payees (on-chain data, EIP-681 links) | each payment | payer address, amount, time; batch co-payees (CHAIN.2) | yes | no memo/name on chain (CHAIN.1) | PASS-R | `cast.rs:491-494` no calldata on a plain transfer |
| The public chain (anyone) | each tx | payer, payee, amount, gas, batch membership, BatchPayer/RecurringPayer schedules, EIP-7702 delegation, chunk ids | inherent | no names/tags/memos on chain; chunk id is a hash | PASS-R (CHAIN.1) / disclosure by design (CHAIN.2-3) | `BatchPayer.sol:47`, `MandateLib.sol:13-23`, `multi/flow.rs:11-12` |
| Keeper / executor | every 5 min for due mandates | the user's own executor key and mandates; no outside party | no team keeper (keeper rejected, PE DECISIONS.md:242) | local key, re-send ceilings (D139, D142) | PASS-R (eligibility) | `docs/policy-engine/DECISIONS.md:242`; `daemon/autopay.rs` |
| Local logs, traces, SQLite, exports | always | S12/S13 scope | — | — | UNDECIDED-R (S12/S13 review) | — |

## ZK answers (the brief's zkAPI question)
- ZK.1 What still links requests if model calls were paid with zkAPI's unlinkable payments: (1) network identity: the user's IP/TLS session to the provider, unless sent through a mixnet/Tor; (2) the API key or account if one is still configured (`<provider>.key`, `core/models.py` `api_key`); (3) prompt content: DR-PRIV-1 shows ENS names, unsaved names, tags, amounts and document names go out in clear, and each is a stable identifier across requests; the planner's context block repeats the same tag/mandate/request labels every turn; (4) timing and rhythm: one P-LLM call per user turn, followed by Q-LLM calls per document chunk, and the 413-compact retry (`models.py:216-225`) give a recognisable per-wallet pattern; (5) model choice and the large, fixed system prompt (catalog render) fingerprint this wallet software; (6) chain correlation: a request mentioning "0.4 ETH to johnsmith.eth" followed minutes later by that public transfer links the prompt to the payer address. zkAPI's unlinkability holds only under its own assumptions (an anonymity set of many users of the same provider, deposits not linkable to the wallet that funds them, and no identifying content in the requests).
- ZK.2 Extra protection needed: route model traffic through Tor/a mixnet or an OHTTP relay; drop API keys in favour of zkAPI tokens; extend masking to ENS names, all person/company names (NER), tags and amounts (bucket or tokenize amounts that the plan only passes through); strip the system prompt's stable labels to per-turn random tokens; add jitter/batching to calls; fund zkAPI deposits from an address unrelated to the wallet; prefer local inference (the engine already refuses `recent{results:true}` until local or zkAPI, `daemon/mod.rs:263-274`).

## Explain vs prepare vs sign (S14 note)
On reading: `rate`, `status`, `history`, `insight`, `activity` and `query` are reads (no card, no signing; `READS` skip the busy lock, `daemon/mod.rs:290-293`); `directory`/`network`/settings prepare a store change behind a confirm or the policy password (`config.rs:30-169`, `net.rs:338-396`); only `pay`, batches, recurring/deposit set-ups and tx_control sign, each after the keystore-password card (S8 scope). The indexer and the rate read never reach a signing path (`daemon/mod.rs:617-680`).

## Checklist rows
| Row | Verdict (PASS-R / FAIL-R <DR-id> / UNDECIDED-R / N/A) | Evidence |
|---|---|---|
| KEY.1 | PASS-R (for my scope) | no key material on the RPC, rate, ENS or indexer paths: `cast` gets only `ETH_RPC_URL`, addresses and numbers (`cast.rs:290-298`); signing is S8 |
| KEY.2 | UNDECIDED-R | passwords travel the socket/card path (S5-S8, S12 reviews); nothing in my files touches them |
| KEY.3 | UNDECIDED-R | remote key handling is S4/S12 (INADEQUACIES 67: non-zeroized `Value`); my files only show the RPC-URL key is scrubbed (`cast.rs:327-347`) |
| KEY.4 | FAIL-R DR-IDX-1, DR-IDX-2 | never logged by the engine (`indexer.rs:198-204` first curl stderr line only), but `.curlrc`/proxy env and loopback-in-clear paths |
| MASK.1 | FAIL-R DR-PRIV-1 | `vault.py:111-118`; `extractor.py:250`; `planner.py:125` |
| MASK.2 | UNDECIDED-R | consent prompt and badge are wallet/pipeline UI (S4/S16); `models.py:193-196` refuses remote when `cloud_allowed` is false, which looks right |
| MASK.3 | UNDECIDED-R | `wallet-host` fallback (Extension D159) not read here |
| NET.1 | FAIL-R (by design, no DR) | the page's host and DNS see the fetch; no proxy option; inherent to reading a URL |
| NET.2 | FAIL-R (by design, no DR) | every read sends addresses to the provider (`cast.rs:220,450,630`); presets are third parties; mitigation is the user's own node/anvil |
| NET.3 | FAIL-R (known: PE INADEQUACIES 66, no new DR) | Landlock by port 443/11434; S16-S18 observation: enforced on this kernel |
| NET.4 | FAIL-R (known: PE INADEQUACIES 78, no new DR) | all payers sent each sync, `daemon/mod.rs:585-588`; skip only if every wallet synced in 30 s (`activity.rs:425-440`) |
| CHAIN.1 | PASS-R | plain transfer has no calldata (`cast.rs:491-494`); batch calldata = chunk hash + addresses + amounts (`abi.rs:235`, `BatchPayer.sol:47`); mandates = payee, amount, cap, schedule (`MandateLib.sol:13-23`); no names, tags, memos or invoice data |
| CHAIN.2 | FAIL-R (by design, no DR) | one `payChunk` lists every payee of a batch under one payer (`BatchPayer.sol:47`) |
| CHAIN.3 | FAIL-R (by design, no DR) | RecurringPayer/MandateExecutor store payee, amount, start, period and count on chain (`MandateLib.sol:13-23`); EIP-7702 delegation visible |
| CHAIN.4 | UNDECIDED-R | EIP-681 link builder not in my files (S1-S3) |
| ZK.1 | PASS-R (answered) | see "ZK answers" |
| ZK.2 | PASS-R (answered) | see "ZK answers" |
| CTRL.1 | PASS-R | plan (local Ollama), check (engine + Cedar), approve (card), sign (`daemon/sign.rs`, local keystore), send (`cast publish` to a public or own RPC): no team service on the path; anvil works fully offline |
| CTRL.2 | PASS-R | required: an RPC (any, incl. own node/anvil) and Foundry `cast`; optional: Ollama (or remote), remote model, Playwright (web reader), Hugging Face (setup), chain indexer (Ephemery history only; default host needs a token from its operator, `indexer.rs:29,123-132`), Chrome (extension) |
| CTRL.3 | PASS-R (eligibility gate) | no team-held key and no server with signing authority: keys only in local Foundry keystores, decrypted in the daemon's signing call; executor key is the user's own local key (INADEQUACIES 51); no keeper (PE DECISIONS.md:242); the indexer and rate are read-only and never reach signing |
| SC02.1 | PASS-R | the only live rate is `rates::quote`, used only by the `rate` read (`daemon/mod.rs:617-630`); never feeds amounts or caps; `swap` is `unsupported`; future swap risk in DR-RATE-1 |
| LLM02.2 | FAIL-R DR-PRIV-1 | ENS, unsaved names, names inside documents not masked; partial addresses in documents not masked (`vault.py:113` full 40-hex only) |

## STRIDE cells (prefix R: = review only)
| ID | S | T | R | I | D | E |
|---|---|---|---|---|---|---|
| B5 | R: PASS `core/models.py` endpoint from user settings (S4 for settings tampering, INADEQUACIES 65) | R: PASS `models.py:226-229` reply parsed and unmasked, then validated by gate | R: N/A no audit trail at provider | R: FAIL DR-PRIV-1 | R: PASS fixed timeouts, local fallback (INADEQUACIES 68) | R: N/A model output goes through the gate |
| B10 | R: FAIL DR-NET-1 (startup provider never checked) | R: PASS-with-limit: reads trusted (INADEQUACIES 6), signed bytes pinned to chain ID `cast.rs:503` | R: PASS receipts stored (`cast.rs:405`) | R: PASS-by-design: provider sees addresses (NET.2); URL keys scrubbed `cast.rs:327-347` | R: PASS cast errors → `bad_rpc`/`preflight_failed` | R: PASS no mainnet path `cast.rs:36-75` |
| B12 | R: FAIL DR-NET-1 (ENS on unchecked provider); INADEQUACIES 64 | R: PASS saved address never re-resolved (`config.rs:46-49`) | R: N/A | R: PASS name shown only after rules `ens.rs:108-115` | R: PASS lookup failure → `unsupported`/code | R: N/A |
| B22 | R: FAIL-by-design INADEQUACIES 77; DR-IDX-3 (spoofed symbols) | R: PASS typed parsing `activity.rs:140-235`; HTTPS | R: N/A | R: FAIL DR-IDX-1, DR-IDX-2 (token); INADEQUACIES 78 (addresses) | R: PASS 8 MiB, 20 s, 3 s wait, 60 s back-off | R: PASS never sends/settles/caps (R-IX-039) |
| B23 | R: FAIL DR-RATE-1 (provider/pool manipulation), DR-NET-1 | R: PASS integer math, pinned addresses `rates.rs:262-283`, `tokens.rs:56-87` | R: N/A | R: PASS no wallet data in quote | R: PASS errors not cached, 64-entry cache | R: PASS display only (SC02.1) |

Notes: B5 — masking covers saved names and addresses only. B10 — chain-ID check exists only in `pay` preflight and calibrate. B12 — Sepolia-only rule uses the pin's ID, not the provider's. B22 — trust in one indexer is documented; token handling is the new part. B23 — single-tier pairs are never cross-checked.

## Leads not raised as items (one line each)
- Indexer error strings (`RpcError.message`, GraphQL `errors[0].message`) reach user messages and the daemon log unfiltered (`indexer.rs:257-258`, `graphql.rs:101`); ratatui and `textContent` likely neutralise control characters: dropped as speculative.
- RPC URL with the key in the host name (`https://KEY.provider.example`) is not scrubbed by `redact`: no preset or common provider does this; dropped.

## Summary
review items 7; dropped as speculative 2; executed tests: 0
