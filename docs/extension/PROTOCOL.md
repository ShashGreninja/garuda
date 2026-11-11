# WinSol Protocol (`winsol-protocol/1`)

The messages between the WinSol extension, `winsol-bridge`, the pipeline and the policy engine. This file is the only full statement of the protocol. The extension (`extension/src/shared/protocol.ts`), the bridge (`extension/bridge/src/policy.rs`) and the mock clients (`extension/dev/`) implement it; other docs link here.

Status labels:

- **Live:** implemented by the extension, the bridge and the mock clients on `f030202`.
- **Proposed:** agreed direction, not implemented.

---

## 1. Transports

```
WinSol extension ──Chrome Native Messaging──▶ winsol-bridge ──Unix socket──▶ pipeline  (pipeline.sock)
                                                            └─Unix socket──▶ engine    (engine.sock)
```

| Hop | Framing | Limits |
|---|---|---|
| Extension ⇄ bridge | Chrome Native Messaging: a 4-byte length in native byte order, then UTF-8 JSON | Bridge → extension at most 1 MiB (Chrome's limit). Extension → bridge at most 12 MiB (an 8 MiB attachment, base64 encoded). |
| Client ⇄ bridge | One JSON object per line (`\n`-terminated UTF-8) on a Unix domain socket | `pipeline.sock`: 12 MiB per line towards the pipeline, 256 KiB from it. `engine.sock`: 900 KiB each way. |

### 1.1 Envelope (extension ⇄ bridge only)

```json
{ "v": 1, "ch": "pipeline", "msg": { "type": "chat.send", "id": "m-01", "conversation": "c-1", "text": "pay vinay 0.01 eth" } }
```

| Field | Rules |
|---|---|
| `v` | `1`. Anything else is rejected. |
| `ch` | `"pipeline"`, `"engine"` or `"bridge"`. `bridge` carries the bridge's own control messages (section 4). |
| `msg` | One message (section 2). |

Clients on the sockets never see the envelope: the bridge strips it towards a client and adds it towards the extension, with `ch` set to the socket the line came from. A client can't choose its channel.

### 1.2 Sockets and the handshake

| Socket | Path | Who connects |
|---|---|---|
| Pipeline | `$WINSOL_HOME/pipeline.sock` | The pipeline (Python) |
| Engine | `$WINSOL_HOME/engine.sock` | The policy engine (Rust) |

`$WINSOL_HOME` defaults to `~/.winsol`. The directory is `0700` and each socket `0600` unless the install script was told to share it with a group (see `extension/bridge/README.md`).

The first line a client sends must be `hello`:

```json
{ "type": "hello", "id": "h-1", "v": 1, "role": "pipeline", "token": "<64 hex chars>" }
```

- `role` must match the socket (`pipeline` on `pipeline.sock`).
- `token` must equal the contents of `$WINSOL_HOME/<role>.token`, compared in constant time. The bridge creates each token file (`0600`, 32 random bytes as hex) on first start if it is missing.
- The bridge answers `{"type":"hello.ok","id":"…","re":"h-1","v":1}` and then forwards traffic, or `{"type":"hello.err","id":"…","re":"h-1","code":"…"}` and closes the connection.
- `hello.err` codes: `bad_hello` (not a valid hello, or not the first line), `bad_version`, `bad_role`, `bad_token`, `busy` (another client already holds this socket).
- One client per socket. A second connection gets `busy`.
- A client that sends nothing valid within 5 seconds is disconnected.
- After the handshake, a line the bridge refuses is answered with `{"type":"error","id":"…","code":"…"}` and not forwarded. Codes: `invalid_json`, `invalid_message`, `type_not_allowed`, `too_large`. The connection stays open.

---

## 2. Messages

Every message is one JSON object with:

| Field | Rules |
|---|---|
| `type` | One of the types below for that channel **and direction**. Anything else is rejected by the bridge and again by the extension. |
| `id` | 1–64 characters of `[A-Za-z0-9_-]`. Unique per sender per session. |
| `re` | Optional. The `id` this message answers. |

Other common rules:

- **Unknown fields are rejected.** Every message has a strict shape.
- **Amounts are wei as decimal strings** (`"10000000000000000"`), never JSON numbers.
- **Addresses** are `0x` plus 40 hex characters. The extension compares them case-insensitively and displays EIP-55.
- **No free text from the engine.** Engine messages carry codes, names, addresses and numbers only. The extension renders its own labels for every code.
- **Pipeline text is untrusted.** `chat.reply` and `chat.question` text is shown as plain text, marked as AI text, after control and bidirectional-override characters are removed. It never reaches the approval window.

### 2.1 Pipeline channel (`pipeline.sock`)

Extension → pipeline:

| Type | Fields | Meaning |
|---|---|---|
| `chat.send` | `conversation`, `text` (1–4000 chars) | The user typed a message |
| `chat.attach` | `conversation`, `name` (1–128), `mime` (`application/pdf`, `image/png`, `image/jpeg`, `image/webp`, `text/plain`), `size` (bytes, ≤ 8 MiB), `data` (base64) | The user attached a file. The extension never opens or renders it. |
| `chat.url` | `conversation`, `url` (`https://` or `http://`, ≤ 2048 chars) | The user pasted a link. The pipeline fetches it; the extension has no network access. |
| `chat.answer` | `conversation`, `question`, `option` | The user picked one option of a `chat.question` |
| `chat.cancel` | `conversation` | Cancel the task in progress |

Pipeline → extension:

| Type | Fields | Meaning |
|---|---|---|
| `chat.reply` | `conversation`, `text` (1–4000 chars) | AI text for the user |
| `chat.question` | `conversation`, `question` (an id), `text` (1–1000), `options` (1–10 of `{id, label}`, label 1–64 chars) | A clarifying question with fixed answers. Never used for the final approval. |
| `request.submitted` | `conversation`, `request` (an id), `sha256` (64 hex) | The pipeline handed request `request` to the engine. The extension then sends `review` to the engine. |
| `chat.error` | `conversation`, `code` (`[a-z_]{1,40}`) | The pipeline stopped. The extension shows its own text for known codes. |
| `pipeline.status` | `state` (`ready`, `busy`, `model_unavailable`) | Health |

### 2.2 Engine channel (`engine.sock`)

Extension → engine:

| Type | Fields | Meaning |
|---|---|---|
| `review` | `request` | Check the request the pipeline submitted |
| `choice.result` | `re`, `request`, `option` | The user's answer to a `choice.request` |
| `password.result` | `re`, `request`, `password` (8–256 chars) or `cancelled: true` | The policy password for a cap override |
| `approval.result` | `re`, `request`, `decision` (`approve`, `reject`), `signed` (list of `{tx, raw}`; empty on `reject`) | The user's decision and the signed transactions |
| `directory.get` | — | Ask for the wallet and payee names |
| `account.register` | `name` (engine name rules: `[a-z0-9 _-]{1,32}`), `address` | Register a WinSol account as an engine payer. Proposed for the real engine (I3). |

Engine → extension:

| Type | Fields | Meaning |
|---|---|---|
| `choice.request` | `request`, `kind`, `subject` (`{name?, address?}`), `options` (list of option ids) | A decision the engine needs. Kinds and options in 2.3. |
| `password.request` | `request`, `reason` (`over_cap`), `breaches` (list of `{payee_address, cap: "tx" \| "weekly", over_wei}`) | The policy password is needed |
| `approval.request` | see 2.4 | Show the approval card and sign on YES |
| `tx.result` | `request`, `tx`, `status` (`sent`, `reverted`, `failed`, `unknown`), `hash` (optional, 0x + 64 hex) | What happened to one transaction. `failed` means it never reached the chain. |
| `request.error` | `request`, `code` (`[a-z_]{1,40}`) | The engine stopped the request (policy deny, bad file, expired …). `too_large`: the approval would not fit one `engine.sock` line. |
| `directory` | `wallets` (list of `{name, address}`), `payees` (list of `{name, address}`) | Names for the address book |
| `engine.status` | `state` (`ready`, `busy`), `network` (`sepolia`, `anvil`) | Health |

### 2.3 Choice kinds

The extension shows its own label for every option id, so the engine can't word an option.

| `kind` | `options` (ids) | Extension label |
|---|---|---|
| `unknown_payee` | `add`, `not_now`, `never_ask` | Add to payees / Not now / Never ask again |
| `pick_mode` | `a`, `b`, `b1`, `b2` | Separate transactions / One batch / Batch per chunk / Batch, refund failures |

### 2.4 `approval.request`

```json
{
  "type": "approval.request", "id": "e-7", "request": "r-1a2b",
  "created_at": 1762761600, "expires_at": 1762761900,
  "network": { "name": "anvil", "chain_id": 31337 },
  "payer": { "name": "savings", "address": "0x70997970C51812dc3A010C7d01b50e0d17dc79C8" },
  "balance_wei": "1200000000000000000",
  "txs": [
    {
      "tx": "S1",
      "unsigned": "0x02f8…",
      "kind": "transfer",
      "payments": [
        {
          "payee_name": "vinay", "payee_address": "0x3C44CdDdB6a900fa2b585dd299e03d12FA4293BC",
          "amount_wei": "10000000000000000", "known": true, "untrusted_source": false,
          "tx_cap_wei": "500000000000000000", "weekly_cap_wei": "1000000000000000000",
          "week_total_wei": "410000000000000000", "overridden": false
        }
      ]
    }
  ]
}
```

| Field | Rules |
|---|---|
| `created_at`, `expires_at` | Unix seconds. `expires_at - created_at` is at most 600. The extension refuses to sign after `expires_at`. |
| `network` | `{name: "sepolia", chain_id: 11155111}` or `{name: "anvil", chain_id: 31337}` only |
| `payer` | Must be an account in the extension's vault |
| `txs` | 1–100 entries, each with a unique `tx` id (`[A-Za-z0-9_-]{1,16}`) |
| `unsigned` | The raw unsigned EIP-1559 transaction (`cast mktx --raw-unsigned`), hex |
| `kind` | `transfer` (one payment, no calldata) or `batch` (`payChunk` calldata covering every payment in the entry) |
| `payments` | 1 for `transfer`, 1–100 for `batch` |
| `payee_name` | Optional (a one-off payee has none) |
| `untrusted_source` | `true` when the payee or amount came from a document or web page |
| caps | Optional wei strings; `week_total_wei` includes this payment |

The extension decodes every `unsigned` itself and checks it against `payments` (section 3). The summary is only a label: if it disagrees with the transaction, the extension refuses to sign.

`approval.result` with `decision: "approve"` carries one `{tx, raw}` per entry of `txs`, where `raw` is the signed transaction. The engine must check each `raw` decodes to its `unsigned` plus a signature from `payer.address` before it publishes.

---

## 3. What the extension checks before it signs

Every check runs on the decoded transaction, not on the summary. Any failure stops the whole request; nothing is signed.

| Check | Rule |
|---|---|
| Schema | The message matches section 2 exactly |
| Expiry | Now ≤ `expires_at`, and `expires_at - created_at` ≤ 600 |
| Network | The transaction's chain id equals `network.chain_id`, which is 11155111 or 31337, and is enabled in settings |
| Type | EIP-1559 (type 2) only |
| Payer | `payer.address` is a vault account |
| Transfer | `to` = the payee address, `value` = `amount_wei`, no calldata |
| Batch | `to` is the payer itself (EIP-7702 self-call) or a contract on the user's allowlist; the selector is `payChunk(bytes32,address[],uint256[],bool)`; the decoded recipients and amounts equal `payments` in order; `value` = their sum |
| Gas | `gas × maxFeePerGas` ≤ the gas ceiling in settings |
| Address book | A saved name must map to its pinned address. A different address under a saved name stops the request. |
| Lookalike | An address that isn't saved but shares its first 4 and last 4 hex characters with a saved one needs the user to type its last 6 characters |
| Untrusted source | Needs the user to type the last 6 characters of the address |
| Spend | Each payment within the per-transaction ceiling; the account's 24-hour and 7-day totals, including reservations, within their ceilings |
| Nonce | The extension has not signed this nonce for this account and chain before, unless the unsigned transaction is identical (then the stored signature is returned) |
| Idempotency | A repeated `request` id with different content is refused |

## 4. Bridge control messages (`ch: "bridge"`)

| Direction | Type | Fields |
|---|---|---|
| Extension → bridge | `bridge.status.get` | — |
| Bridge → extension | `bridge.status` | `pipeline`, `engine`: `"connected"` or `"disconnected"`, `version` |
| Bridge → extension | `bridge.error` | `code` (`invalid_json`, `invalid_envelope`, `invalid_message`, `type_not_allowed`, `too_large`, `not_connected`), optional `ch`, optional `re` |

The bridge sends `bridge.status` on start and whenever a client connects or disconnects.

## 5. Versioning

- Additive changes (a new optional field or a new message type) keep `v: 1`. The bridge's allowlist and the extension's schemas change in the same PR.
- A breaking change moves to `v: 2`. The bridge and extension reject versions they don't support.
