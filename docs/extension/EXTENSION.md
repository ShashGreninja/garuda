# Browser extension

The one place for the Chrome extension (`extension/`) and its native host (`policy-engine/bridge/src/bin/wallet-host.rs`): what it does, what is broken, what it can't do yet, and where each decision is. Kept current: update it in the same commit as any extension change (see "Keeping this up to date").

How it works is in [ARCHITECTURE.md](ARCHITECTURE.md); why it is built that way in [DECISIONS.md](DECISIONS.md); what it can't do yet in [INADEQUACIES.md](INADEQUACIES.md); open work and its owners in [ISSUES.md](ISSUES.md). This file is the summary: what works, what is broken, what isn't tested.

State: all of this is on `extension-wallet-fix` (PR #59 into `extension-wallet`), not on `main`.

## Files in this folder

| File | What |
|---|---|
| `EXTENSION.md` | This file: features, errors, limits, decisions, test coverage |
| [ARCHITECTURE.md](ARCHITECTURE.md) | How it works: processes, the four message protocols, a chat turn end to end, the model call, storage, install modes, what protects what |
| [DECISIONS.md](DECISIONS.md) | D119 to D131, append-only; numbers shared with `docs/policy-engine/DECISIONS.md` |
| [INADEQUACIES.md](INADEQUACIES.md) | Limits 69 to 76; numbers shared with `docs/policy-engine/INADEQUACIES.md` |
| [ISSUES.md](ISSUES.md) | Open work with an owner: I1 to I11 |
| [TEST-REPORT.md](TEST-REPORT.md) | Every test run of the extension (anvil, Ephemery, local model, real Chrome) and errors E1 to E19 in full |
| [RED-TEAM.md](RED-TEAM.md) | Red-team review of the extension and the native host: findings R1 and R2, and the paths that held |

Setup and day-to-day use are in [`extension/README.md`](../../extension/README.md). The engine side is in [ENGINE-SOCKET.md](../ENGINE-SOCKET.md) and [PIPELINE-OUTPUT.md](../PIPELINE-OUTPUT.md).

## How it fits together

| Piece | File | Job |
|---|---|---|
| Side panel | `panel.html`, `panel.js`, `cards.js`, `menu.js`, `sessions.js` | The chat, wallet and settings pages. Draws what the engine sent; builds no requests; never sees a password |
| Approval window | `approve.html`, `approve.js` | Opens when the engine asks something; holds the only password fields; closing it declines |
| Service worker | `background.js` | The one connection to the host; saved chats; passes answers on only from the approval window |
| Native host | `wallet-host.rs` | The trust boundary (D119): allow-lists browser messages, binds answers to open prompts, stamps `requested_at` and meta, makes the model call, talks to `engine.sock` |
| Assistant | `native-host/mock_pipeline.py` | Stand-in pipeline started by the host: typed commands by rule, everything else through the model. No network, key or socket |
| Install | `native-host/install.sh`, `native-host/install.ps1` | Register the host with Chrome on Linux, or on Windows for a host in WSL |

## Features

Status: **Works** = tested end to end (where in the last column); **Built** = in the code, not tested end to end; **Partial** = works with a stated gap; **Missing** = not built.

| Feature | Status | Decision | Tested in |
|---|---|---|---|
| Chat in the side panel, cards drawn from engine fields only | Works | D119 | TEST-REPORT §9 (real Chrome) |
| Approval window: resolved payee and full address, amount, caps, this week's total, gas, tag, 10-minute timer, keystore password | Works | D119 | §9 (real Chrome, payment sent) |
| Host allow-list; answers only to the host's own open prompt | Works | D119, RED-TEAM R1 | RED-TEAM R1 re-test |
| Pay one payee, an address, several payees in one batch, over the per-payment cap with the policy password | Works | | §2, §7, §8 |
| Pay an ENS name | Partial: Sepolia only, refused elsewhere by design | | §2 (ENS on Sepolia untested) |
| Several requests in one message: dependent ones as one `sequence`, independent ones in turn, if/else on a balance, a weekly cap left or SQL | Works | D126, D129 | §7, §8 |
| CLI commands typed as in the CLI, never sent to the model (`help` lists them) | Works | D125 | §7, §8 |
| Admin ops from the page (batch mode, watchdog, speed up, cancel, mandates, RPCs, ...) with the engine's own prompts | Works | D123 | §7, §8 |
| Reads: status, history, `insight` (one SQL number), `activity` (chain transfers from the indexer, Ephemery) | Works | D124, D126 | §5, §7, §8, §9 |
| History filters kept only when the user's words name them | Built | D130 | `to_actions` checks only |
| Recurring payments (EIP-7702 mandates) and payment requests by chat | Works | | §7, §8 |
| Only the engine reports success; fixed sentences for what the wallet can't do (mainnet, swaps, other tokens) | Works | D127 | §7, §8, §9 |
| Prompt-injection text in a message changes nothing past the approval card | Works | D127 | §7, §8 |
| Attach up to 8 files (600 KB) to the payment the assistant makes | Partial: stored, never read (INADEQUACIES #72) | D120 | |
| Saved chats: pin, rename, search, date groups | Built | D121 | |
| Chosen wallet is the default payer | Built (tests had one wallet) | D122 | |
| Network and RPC switcher in the header; earlier prompts with the arrow keys | Built (`b6a7648`, from `extension-wallet`) | | |
| Model: Groq `gpt-oss-120b`; the real wait on a 429; ollama when the quota runs out, or always with `WALLET_LLM=ollama` | Works (fallback on a real 429 not exercised) | D128, D129 | §7, §8, §9 (`qwen3.5:9b`) |
| Linux and WSL install scripts | Built | | |
| Host log private (`~/.local/state/ef-wallet/wallet-host.log`, 0600, message types only) | Works | RED-TEAM R2 | RED-TEAM R2 re-test |
| Light and dark themes | Built | | |
| CLI features with no way in from the extension | None left of the 20 in E9 | D123, D125 | §7 |

## Errors

Full detail (seen, cause, fix) is in the report named in the last column. Severity as in TEST-REPORT §3: High = money or data wrong or silently skipped; Medium = wrong or misleading answer, or a feature broken; Low = cosmetic, quota or environment.

| ID | Error | Severity | Status | Detail |
|---|---|---|---|---|
| E1 | Paying an address that never held ETH failed on Ephemery (gas cap) | High | Fixed (engine D116) | TEST-REPORT §3 |
| E2 | Two dependent steps in one message: one dropped silently | High | Fixed (D126) | §3, §7 |
| E3 | Two independent asks in one message: one dropped | High | Fixed (D126) | §3, §7 |
| E4 | "How much" questions got a list or wrong numbers | Medium | Fixed (D126) | §3, §7 |
| E5 | Assistant text claimed success before the engine answered | Medium | Fixed (D127) | §3, §7 |
| E6 | "Sorry, I couldn't answer that one" for ordinary requests (Groq 400) | Medium | Fixed (D127) | §3, §7 |
| E7 | Groq quota about 85 messages a day; the panel hid the real wait | Medium | Mitigated (D128: real wait, ollama fallback) | §3, §7 |
| E8 | Model replies offered things the wallet doesn't do | Medium | Fixed for unsupported features (D127); chat lines still model text (INADEQUACIES #76) | §3, §7 |
| E9 | 20 CLI features unreachable from the extension | Medium | Fixed (D123, D125) | §3, §7 |
| E10 | One Ephemery RPC failure ends the request | Low | Open: engine retry deferred (I1) | §3 |
| E11 | A payment far over the balance asks for the policy password first | Low | Open: engine fix deferred (I2) | §3, §8 |
| E12 | Instructions pasted in a message are followed by the model | Low | Mitigated: the card holds; prompt rule (D127) | §3, §7, §8 |
| E13 | "remove tag" had no chat kind | Low | Fixed (D125, D126) | §3 |
| E14 | The first panel build showed "Connected" too early | Low | Fixed upstream | §3 |
| E15 | No Linux setup for the native host | Low | Fixed: `install.sh` (`0f129e2`) | §3 |
| E16 | The same question gets different kinds on different models | Low | Reduced (D125); INADEQUACIES #76 | §3, §7 |
| E17 | This machine: keystores mode 664, no indexer token for the system daemon, keys pasted in chat | Low | Needs the user (I6) | §3, §7 |
| E18 | The chain indexer answers HTTP 520 / 530 now and then | Low | Open: engine retry deferred (I3) | §3 |
| E19 | Background reads get `busy` while an approval card is open | Low | Open: panel re-read not checked (I4) | §9 |
| R1 | Demo mode picks the newest `/tmp/wallet-demo.*` socket, so another local user can pose as the engine | High (demo mode, shared machine) | Narrowed: unsolicited prompts dropped; socket ownership check and fixed demo path still open (I5) | RED-TEAM finding 1 |
| R2 | `/tmp/wallet-host.log` world-readable, with password answer lengths | Low | Fixed | RED-TEAM finding 2 |
| - | "How much did I spend" and "who did I pay the most" count the indexer's transfers from other apps (`all_transfers`, D114): 108.8 ETH "this week" | Unrated | Open: needs a decision (I7) | §8, §9 |

## Limits ([INADEQUACIES.md](INADEQUACIES.md))

| # | Limit | Fix it needs |
|---|---|---|
| 69 | The pipeline child isn't sandboxed (runs as the user) | The pipeline sandbox, applied by the host |
| 70 | A running `wallet-host` isn't replaced when its binary is | A version handshake in `ready` |
| 71 | Rendering is hand-written per `status` section | A schema-driven renderer |
| 72 | Attachments are stored but never read | The pipeline's OCR and Q-LLM path |
| 73 | Saved chats aren't encrypted (`chrome.storage.local`) | See INADEQUACIES #73 |
| 74 | Some admin ops run with no prompt | See INADEQUACIES #74 (two options) |
| 75 | What the assistant gets back from the engine for a plan | See INADEQUACIES #75 |
| 76 | The model still writes `chat` lines and picks the kind | See INADEQUACIES #76 |

## Decisions ([DECISIONS.md](DECISIONS.md))

| # | Decision |
|---|---|
| D119 | The native host is the trust boundary; what the browser may send |
| D120 | Attachments go with the assistant's `pay` |
| D121 | Saved chats in the service worker; real stages in the working indicator |
| D122 | The chosen wallet is the default payer |
| D123 | `wallet-host` forwards `admin` ops (supersedes part of D119) |
| D124 | `activity` reads and the on-chain activity card |
| D125 | Typed commands by fixed rules |
| D126 | Several requests per message: `sequence`, plans, conditions |
| D127 | Only the engine says a request succeeded; fixed sentences |
| D128 | The quota's real wait; local model fallback |
| D129 | Hardening for a small local model |
| D130 | History filters only from the user's own words |
| D131 | This folder, its own doc set |

## Not tested yet

Tracked as I8 in [ISSUES.md](ISSUES.md).

- The docked side panel opened from the toolbar icon (§9 ran `panel.html` in a tab).
- Speed up and cancel on a payment that is really stuck.
- Going over a weekly cap with the policy password on Ephemery.
- ENS on Sepolia.
- The ollama fallback on a real Groq 429.
- Saved chats, attachments and the network / RPC switcher in a real Chrome window.
- The merge commit after `0f129e2` (D130) in a real Chrome window.

## Keeping this up to date

- **A feature changes:** update its row in Features (status, decision, where tested) in the same commit. Keep the row in `docs/FEATURES.md` in step.
- **How it works changes:** edit [ARCHITECTURE.md](ARCHITECTURE.md) in place.
- **A decision is made:** append it to [DECISIONS.md](DECISIONS.md) (append-only) with the next number across both decision files (this folder's and `docs/policy-engine/`'s), then add a line to Decisions here.
- **A limit is found or fixed:** add it to [INADEQUACIES.md](INADEQUACIES.md) with the next number across both files, or remove it with a DECISIONS entry saying how; then update Limits here.
- **Open work needs an owner or a decision:** add a row to [ISSUES.md](ISSUES.md) with the next `I` number; when it is done, set `Resolved in <commit hash>`.
- **An error is found:** give it the next `E` number, write it up (seen, cause, fix) in the test report it came from, and add a row to Errors. When it is fixed, change its status here and name the decision or commit; never delete the row.
- **A new test run or review:** a new section in [TEST-REPORT.md](TEST-REPORT.md), or a new report file in this folder listed under "Files in this folder". Move its coverage gaps into "Not tested yet".
