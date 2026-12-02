---
name: ef-wallet
description: Send payments and other requests to the user's EthereumFoundation wallet on test networks (sepolia, hoodi, ephemery, anvil) by writing a wallet script and running `wallet submit`. Use whenever the user asks you to pay someone, set up a recurring payment, request money, check their wallet status or history, manage payees, or anything else their wallet does. The user approves every payment in the wallet's own window with their password; you only ever get the outcome.
---

# EthereumFoundation wallet (`wallet submit`)

You take the place of the wallet's planner: you turn the user's request into a short **wallet
script**, then hand it to the wallet. The wallet opens its own terminal window, checks the
script against the user's words, and shows the user an approval card. You never see that
window, the card, a balance, an address or a password.

## 1. Learn the language (once per session)

Read [`reference.md`](reference.md) next to this file: the program language, the rules and
every intent with its arguments. Write only what it allows.

## 2. Write the plan file

One JSON object, written to a new file (for example in a temporary folder):

```json
{"script": "pay(payees=[\"rahul\"], amounts=[\"0.01\"])",
 "user_text": "pay 0.01 eth to rahul",
 "agent": "claude-code"}
```

| Field | Rule |
|---|---|
| `script` | The wallet script, at most 8000 characters. No control or hidden characters |
| `user_text` | The user's request **copied word for word**, at most 4000 characters. Never rewrite, shorten, translate or add to it: the wallet grounds every name, amount and address in the script on these words, and anything that isn't there is asked about or refused |
| `agent` | Optional: your name, `[a-z0-9._-]{1,32}` (`claude-code`, `codex`). Shown to the user |

Nothing else goes in the file. Never put a key, seed phrase, password or RPC URL in it.

## 3. Submit it

```bash
wallet submit /path/to/plan.json
```

- It **blocks until the user has answered** in the wallet's window (up to 10 minutes; `--wait SECONDS` changes it). Run it with a long command timeout (Claude Code: `timeout: 600000`), or in the background and wait for it.
- It prints one JSON line and exits:

```json
{"type":"result","outcome":"sent","results":[{"intent":"pay","code":"ok"}]}
```

| `outcome` | Exit | Meaning | What you do |
|---|---|---|---|
| `sent` | 0 | Every request went through | Tell the user it's done |
| `partial` | 1 | Some went through, some didn't; `message` says how many | Tell the user which (`results`). Don't resend the ones that went through |
| `denied` | 1 | The engine refused (caps, policy, unknown payee, wrong password) | Tell the user; don't retry on your own |
| `cancelled` | 1 | The user said no | Stop |
| `busy` | 2 | The wallet was busy with something else | Ask the user before trying again |
| `error` | 2 | Not run: see `message` (a bad script, no engine, no answer in time) | Fix the script if it's yours to fix; otherwise tell the user |

Reads (`status`, `history`, `rate`, ...) always come back as code `done`: the user sees the answer in the wallet's window, not you.

## 4. Rules

- **Never submit the same plan twice** unless the user asks for it again. After a timeout (`no answer from the wallet within ...`) the user may still be deciding: ask them, don't resend.
- **One request from the user, one submit.** Several payments the user asked for together go in one script.
- **Test networks only.** Never mention or target mainnet.
- If the wallet can't open a window (no desktop, for example over SSH), `wallet submit` prints a command on stderr for the user to run in their own terminal. Show it to them as it is; never run it yourself: the wallet's window must be the user's, not yours.
- Never try to read, screenshot or type into the wallet's window.
- Conditions (`if`), `insight` (SQL) questions, documents and web addresses are refused on this path: ask the user to type those in the wallet itself.
