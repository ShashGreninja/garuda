# Claude Code mask proxy (LiteLLM + Presidio)

A local gateway between Claude Code, used as the external harness (`wallet submit`, [AGENT-INBOX](AGENT-INBOX.md)), and Anthropic. It masks wallet and personal data in every request, redacts secrets for good, and restores the masked values in the replies, so Claude can still write a correct plan file without Anthropic seeing the real values. It works with a Claude Pro/Max subscription: Claude Code keeps its own login and the gateway passes it on. Code: `tools/mask-proxy/claude/`; tests and test scripts (`try.py`, `demo.py`, `fake_anthropic.py`): `tools/mask-proxy/claude-tests/`. The older mitmproxy addon for Gemini (`tools/mask-proxy/mask_secrets.py`) is unchanged.

Status: **prototype**, tested against a fake Anthropic (`fake_anthropic.py`), not yet against a live subscription session.

## 1. Running it

| Step | Command |
|---|---|
| Install and start (terminal 1) | `tools/mask-proxy/claude/run.sh proxy` (uv project, Python 3.12, listens on `127.0.0.1:4000` only, `MASK_PORT` to change). Add `--show` to watch every swap and keep the proof log (section 7) |
| Claude Code through it (terminal 2) | `tools/mask-proxy/claude/run.sh claude [claude args]` |
| Your own `claude` | `eval "$(tools/mask-proxy/claude/run.sh env)"`, then `claude` |
| Private words | One per line in `~/.mask-proxy/words.txt` (names, payee names), `#` comments; re-read whenever it changes |
| Proof of the last exchanges | `tools/mask-proxy/claude/run.sh proof` (`-n N`, `--all`) |
| Your own prompts, offline | `tools/mask-proxy/claude/run.sh try` (type prompts), `run.sh try "PROMPT"`, or `run.sh try -` for a whole text on stdin. Shows what Anthropic would get, what was redacted, and the restored reply. Nothing is sent; uses your `words.txt` and a throwaway copy of the table |
| Demo, no subscription needed | `tools/mask-proxy/claude/run.sh demo`, or `run.sh demo "PROMPT"` to send your own prompt through the full gateway to the fake Anthropic (uses a copy of your `words.txt`) |
| Tests | `cd tools/mask-proxy/claude-tests && uv run --project ../claude pytest -q` (the `integration` tests start the real gateway) |

`run.sh claude` unsets `ANTHROPIC_API_KEY` and `ANTHROPIC_AUTH_TOKEN`, sets `ANTHROPIC_BASE_URL=http://127.0.0.1:4000` and adds `x-litellm-api-key` through `ANTHROPIC_CUSTOM_HEADERS`. Choose "Claude account with subscription" at login. `run.sh proxy` refuses to start while `ANTHROPIC_API_KEY` is set, so requests can't silently bill an API key.

## 2. Pieces

| File | Role |
|---|---|
| `masker.py` | Finds values with Presidio recognizers, redacts secrets, keeps the value ↔ placeholder table, restores whole messages and event streams. No LiteLLM imports |
| `eth_guard.py` | LiteLLM guardrail (`pre_call` + `post_call`, `default_on`): masks `/v1/messages` bodies, restores non-streamed and streamed replies |
| `serve.py` | Starts LiteLLM's app behind an ASGI wrapper: masks `/v1/messages/count_tokens` (LiteLLM runs no guardrail there) and answers 404 for every route not in its allowlist |
| `config.yaml` | One `anthropic/*` deployment, no API key (the caller's subscription token is forwarded), master key from `LITELLM_MASTER_KEY`, message logging and spend logs off |
| `run.sh` | Makes the local gateway key (`~/.mask-proxy/litellm-key`, 0600), starts the proxy or Claude Code |
| `proof.py` | Proof log (`~/.mask-proxy/proof.jsonl`, 0600) and its viewer; the live lines printed with `--show` |
| `try.py` | Masks prompts you type, offline, and shows the round trip with the leak and left-over checks |
| `demo.py` | Starts the gateway in front of `fake_anthropic.py` in a temporary folder, sends two Claude Code turns and prints the live view, a raw search of what the fake Anthropic received, and the proof |
| `fake_anthropic.py` | Test upstream: records what reaches "Anthropic", answers with the placeholders it got, split over deltas and odd byte pieces |

## 3. Requests

| What | Treatment | Placeholder |
|---|---|---|
| Address, `0x` + 40 hex | Masked | `<ETH_ADDRESS_n>` |
| `0x` + 64 hex (tx hash, unlabeled key) | Masked | `<ETH_HASH_n>` |
| ENS name `*.eth` | Masked | `<ENS_NAME_n>` |
| Email (Presidio `EmailRecognizer`) | Masked | `<EMAIL_ADDRESS_n>` |
| Phone (Presidio `PhoneRecognizer`), only with a leading `+` or separators | Masked | `<PHONE_NUMBER_n>` |
| Line of `words.txt`, any case (Presidio deny list) | Masked | `<PRIVATE_WORD_n>` |
| Amount: a number written with a crypto unit, any case, plural `s`, and for names of 7+ letters up to two extra letters for typos (`5 eth`, `7 Eth`, `0.3 BTC`, `5 bitcoine`, `100 sats`, `12ETH`). Default units: `eth ether gwei wei weth btc bitcoin sat sats satoshi wbtc usdc usdt dai sol matic pol bnb`; `MASK_AMOUNT_UNITS` replaces the list. A number without a unit is never masked. The number is replaced, the unit kept: `5 eth` → `<AMOUNT_1> eth` | Masked only in text you typed and in Claude's own replies; never in the system prompt, `<system-reminder>` context (CLAUDE.md and the like), tool_use input or tool/MCP results | `<AMOUNT_n>` |
| Person names (spaCy NER) | Masked only with `MASK_NER=1`, only in user-role text | `<PERSON_n>` |
| Labelled private key (`private key`, `secret key`, `signing key`, `pk`, `NAME_KEY=`) | Redacted for good | `[REDACTED_PRIVATE_KEY]` |
| Seed phrase, 12+ BIP-39 words in a row | Redacted for good | `[REDACTED_SEED_PHRASE]` |
| API token (`ghp_`, `github_pat_`, `sk-`, `xox?-`, `AKIA`, after `Bearer`) | Redacted for good | `[REDACTED_API_TOKEN]` |

- **Walked:** `system`; in `messages`, text blocks, `tool_use.input` (every string inside), `tool_result` content, text `document` sources.
- **Not touched:** thinking and redacted_thinking blocks (signed by Anthropic; a change fails the next turn), tool definitions, images.
- **Stable:** the same value always gets the same placeholder (table in `~/.mask-proxy/claude-table.json`, 0600, written atomically), so the conversation stays consistent and the prompt cache still hits. Per-block results are cached because Claude Code resends the whole conversation each turn.
- **Told:** a short system block explains the placeholders to the model and says to copy them exactly (`MASK_NOTE=0` turns it off).
- **Placeholder shape:** nothing like an address, so a value that is not restored fails loudly at the wallet instead of becoming a payment to a fake address.

## 4. Replies

| Reply | Restored |
|---|---|
| Non-streamed message | Text blocks and `tool_use.input` |
| Event stream | `text_delta` and `input_json_delta`, per block: a tail that could be the start of a placeholder is held back and joined to the next delta, and flushed just before that block's `content_block_stop`. In `partial_json` the value is JSON-escaped, and `<…>` placeholders are restored too |
| Thinking, signatures | Left as they are |

So a `wallet submit` plan that Claude writes with a Write or Bash tool call reaches disk with the real address or payee name, and `user_text` comes back as the user typed it.

## 5. Why not LiteLLM's built-in Presidio guardrail

Checked in LiteLLM 1.112.0 (`proxy/guardrails/guardrail_hooks/presidio.py`):

| Gap | Effect with Claude Code |
|---|---|
| Masks only `text` blocks | Tool results (file reads, command output) and `system` go out unmasked |
| Restores only `text` blocks of an Anthropic reply | Tool calls come back with placeholders, so a plan file holds `<PERSON_1>` |
| No Ethereum recognizers; spaCy NER on code | Addresses and keys aren't found; in a test on `AGENTS.md` NER tagged "Pipeline", "Git", "pay.json" and "↔" as people, at 2.2 s per 9 KB |
| `/v1/messages/count_tokens` runs no guardrail | The whole unmasked conversation is forwarded (fixed here in `serve.py`) |

The pattern recognizers alone take about 0.2 s for 375 KB.

## 6. Limits

- **Only what the recognizers know is masked.** Names not in `words.txt` (with NER off), street addresses, amounts and free-text descriptions of the user are sent as they are.
- **Thinking blocks are sent as they were received.** They only ever hold placeholders, unless a value was added to `words.txt` after the model already saw it in clear.
- **Secrets are redacted, not refused.** Section 6 of [HARNESS-SECURITY-POLICY](HARNESS-SECURITY-POLICY.md) asks a harness *recording* to abort on a secret; for the live model link the proxy redacts instead, so one `cat .env` doesn't make the Claude Code session unusable (the secret would be resent every turn). The secret still never leaves the machine.
- **Unlabelled 64-hex without `0x`** isn't caught (file hashes look the same).
- **The table holds real values.** It is 0600 under a 0700 folder; delete `~/.mask-proxy/claude-table.json` to forget them (placeholders in old conversations then stay unrestored).
- **Subscription forwarding** needs LiteLLM ≥ 1.81.14 (pinned 1.112.0). Claude Code's own login and token refresh go straight to Anthropic, not through the proxy. Check Anthropic's usage terms for gateways yourself.
- **Not yet run against a live subscription session**; only the fake upstream.

## 7. Seeing it happen (proof)

`run.sh proxy --show` sets `MASK_SHOW=1` and `MASK_PROOF=1`.

| Where | What it shows |
|---|---|
| Proxy terminal (`MASK_SHOW`) | Per request: `→ to Anthropic`, each value ⇒ placeholder in the newest message, secrets redacted, and the leak check. Per reply: `← to Claude Code`, each placeholder ⇒ value, and how many placeholders were left |
| `run.sh proof` (`MASK_PROOF`) | Per exchange, four stages: 1. what Claude Code sent (newest message), 2. what Anthropic saw, 3. each text and tool_use block as Anthropic replied, 4. the same blocks as Claude Code got them. Placeholders and restored values are highlighted |

| Check | How it is done | Passes when |
|---|---|---|
| Leak check | Every value in the table is searched for (case-insensitive, as a whole word) in the whole body sent: system, full history, tool results | None is found |
| Left-over check | Known placeholders are searched for in the text and tool_use blocks delivered to Claude Code (thinking excluded) | None is found |

- The proof log holds real values (like the table) but never a secret: stage 1 is shown with `[REDACTED_...]` in place of keys, seed phrases and tokens. Delete `~/.mask-proxy/proof.jsonl` when done; it is only written with `--show`.
- Texts are cut at 4000 characters per stage; the leak check always runs on the whole body.
- `run.sh demo` is the same proof against the fake Anthropic, plus a direct search of the raw bytes the fake received. It uses a temporary folder and never touches your own table, words or proof log.

## 8. Amounts across turns

Amounts are masked only where they are yours, so a restored reply would otherwise carry them out in clear on the next turn (Claude Code sends every reply back as history, e.g. a plan file's `pay(to, 5)`). The gateway remembers each reply it restored (what Claude Code got → what Anthropic sent, at most 5000, in memory) and puts Anthropic's own placeholder version back into the history. Text is matched exactly, tool_use input by its JSON value. If the memory has lost a reply (the gateway restarted), amounts in Claude's text are still masked by pattern; amounts in an older tool_use input are then sent as they are.

The number is masked and the unit kept, so a placeholder restores to a bare number where a script needs one (`pay(to, <AMOUNT_1>)` → `pay(to, 5)`). The leak check looks for an amount written as an amount (number plus unit) outside `<system-reminder>` blocks, since bare numbers are everywhere; a system prompt that holds the same amount shows as a leak.

