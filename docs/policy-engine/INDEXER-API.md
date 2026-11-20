# EVM Ephemery Indexer v2 — Developer & User Manual

> **Base URL:** `https://rpc.tanishq.fyi/apps/indexer/`  
> **Protocol:** JSON-RPC 2.0 (`POST`) with HTTP `GET` for diagnostics.  
> **Internal Service Port (on the indexer's own host):** `http://127.0.0.1:9301`

---

## 1. Quickstart & Conventions

All queries are standard JSON-RPC 2.0 `POST` requests. Every request must include `Content-Type: application/json`.

### Authentication
When accessing from outside the local server network, provide Cloudflare Service Token headers:
```http
CF-Access-Client-Id: <YOUR_CLIENT_ID>
CF-Access-Client-Secret: <YOUR_CLIENT_SECRET>
```

### Request Structure
```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "<method_name>",
  "params": ["<required_arg_1>", { "<optional_options>" }]
}
```

### Shared Range & Pagination Options
Methods marked with **`[range]`** accept these optional filter fields in their trailing options object:

| Parameter | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `window_secs` | `integer` | — | Shorthand for rolling time window (`now - window_secs`). |
| `from_time` | `integer` | — | Unix timestamp start (seconds). |
| `to_time` | `integer` | — | Unix timestamp end (seconds). |
| `from_block` | `integer` | `0` | Starting block number (inclusive). |
| `to_block` | `integer` | `head` | Ending block number (inclusive). |
| `limit` | `integer` | `100` | Max items per page (1 to 1000). |
| `cursor` | `string` | — | Cursor string from previous page (`next_cursor`). |
| `order` | `string` | `"desc"` | Sort direction: `"desc"` (newest first) or `"asc"`. |

---

## 2. Address & Activity

### `idx_addressActivity` `[range]`
Unified feed of all activity involving an address (ETH transfers, token events, staking withdrawals).

* **Params:** `[address, options?]`
* **Options:**
  * `direction`: `"in"`, `"out"`, or `"any"` (default)
  * `kinds`: Array of `"tx"`, `"token"`, `"withdrawal"`, `"created"`
  * `counterparty`: Filter to activity with a specific other address
  * `min_value_wei`: Filter by minimum ETH transfer value
* **Example:**
```json
{
  "method": "idx_addressActivity",
  "params": [
    "0x6Cc9397c3B38739daCbfaA68EaD5F5D77Ba5F455",
    { "direction": "in", "limit": 10 }
  ]
}
```

---

### `idx_addressSummary`
All-time lifetime metrics for an address. Returns `null` if never active on this chain cycle.

* **Params:** `[address]`
* **Returns:**
```json
{
  "address": "0x6Cc9...",
  "first_seen": { "block": 943, "timestamp": 1792711968 },
  "last_seen": { "block": 150864, "timestamp": 1794721464 },
  "tx_out": 158,
  "tx_in": 0,
  "wei_out": "43527500000000000000000",
  "wei_in": "0",
  "fees_paid_wei": "39453600138087600",
  "token_transfers_out": 158,
  "token_transfers_in": 0,
  "counterparties_out": 89,
  "next_nonce": 170
}
```

---

### `idx_addressDaily`
Daily aggregated activity time-series for accounting, analytics, or charting.

* **Params:** `[address, options?]`
* **Options:** `{"days": 30}` or `{"from_time": ..., "to_time": ...}`
* **Returns:** Array of daily objects: `[{ "day": "2026-11-15", "tx_out", "tx_in", "wei_out", "wei_in", "fees_wei" }]`.

---

### `idx_counterparties` `[range]`
Automatic address book listing everyone an address has sent to or received from.

* **Params:** `[address, options?]`
* **Options:** `direction`: `"out"` (payees) or `"in"` (payers); `sort`: `"recent"`, `"volume"`, or `"count"`.

---

### `idx_txCount` `[range]`
Quick volume counters within a timeframe.
* **Returns:** `{"total": 158, "out": 158, "in": 0}`.

---

## 3. Spending Limits, Caps & Allowances

### `idx_spent` `[range]`
Calculates total Wei sent by a payer to all recipients or to a specific payee.

* **Params:** `[payer, options?]`
* **Options:** `to` (optional counterparty), `window_secs`, `from_time`, `to_time`.
* **Example (Check 7-day spend):**
```json
{
  "method": "idx_spent",
  "params": [
    "0x6Cc9397c3B38739daCbfaA68EaD5F5D77Ba5F455",
    { "window_secs": 604800 }
  ]
}
```

---

### `idx_received` `[range]`
Calculates total Wei received by an address.

* **Params:** `[payee, options?]`
* **Options:** `from` (optional sender filter), `include_withdrawals` (`true`/`false`).
* **Returns:** `{"total_wei": "1000000000000000000", "tx_count": 5, "withdrawals_wei": null}`.

---

### `idx_wouldExceed` `[range]`
Pre-flight check before broadcasting: checks if a proposed payment would breach a rolling cap.

* **Params:** `[payer, cap_wei, amount_wei, options?]`
* **Returns:** `true` if limit breached, `false` if authorized.

---

### `idx_spendByCounterparty` `[range]`
Ranks all payees by volume sent to them, largest first.

---

## 4. Counterparty Relationships

### `idx_pairSummary`
Two-way summary between Address A and Address B.
* **Params:** `[addressA, addressB]`
* **Returns:** `a_to_b` and `b_to_a` stats (tx count, total Wei, first seen, last seen).

### `idx_pairTxs` `[range]`
List of individual transactions between two accounts.

### `idx_hasSentTo`
Boolean check: has Address A ever successfully sent funds to Address B?
* **Params:** `[addressA, addressB]`
* **Returns:** `true` or `false`.

---

## 5. Transactions & Contracts

### `idx_tx`
Fast lookup of a mined transaction from SQLite (includes decoded token transfers).
* **Params:** `[tx_hash]`

### `idx_txByNonce`
Finds an indexed transaction by sender and nonce (useful for checking if a pending transaction was replaced or confirmed).
* **Params:** `[sender, nonce]`

### `idx_contractCalls` `[range]`
List of transactions calling into a smart contract. Supports filtering by 4-byte selector (`"selector": "0xa9059cbb"`).

### `idx_newContracts` `[range]`
Feed of newly deployed smart contracts on the network.

---

## 6. Tokens (ERC-20 & ERC-721)

### `idx_tokenTransfers` `[range]`
All incoming or outgoing token transfer events for an address.

### `idx_tokenActivity` `[range]`
All transfers of a specific token contract.

### `idx_tokenInfo`
Returns token metadata (`decimals`, `kind`: 20 or 721).

### `idx_tokenBalance` `[range]`
Computes the token balance derived from on-chain transfer events up to any block height.

### `idx_topTokens` `[range]`
Rankings of the most active tokens on the network by transfer volume.

---

## 7. Gas & Network Analytics

### `idx_feesPaid` `[range]`
Total Wei burned in gas fees by an address across any timeframe.

### `idx_gasPriceStats` `[range]`
Network gas price distribution (`min`, `p10`, `p50`, `p90`, `max`, `avg`).

### `idx_mostExpensiveTx` `[range]`
Locates the transaction that burned the highest gas fee in a given window.

### `idx_networkDaily`
Macro network-level time-series: total daily blocks, transactions, active addresses, and fees.

### `idx_topAddresses` `[range]`
Leaderboard of top network addresses by `"sent"`, `"received"`, `"txs"`, or `"fees"`.

---

## 8. Block & Time Utilities

### `idx_blockAtTime`
Converts any Unix timestamp to the nearest on-chain block number:
* **Params:** `[unix_timestamp]`
* **Returns:** `{"block": 150864, "timestamp": 1794721464, "diff_seconds": 4}`

### `idx_block`
Quick block lookup from SQLite without touching Geth.
* **Params:** `[block_number]`

---

## 9. System Diagnostics

### `idx_syncStatus`
Current sync position relative to the Geth node:
```json
{
  "indexed_block": 151940,
  "node_head": 151940,
  "safe_block": 151890,
  "finalized_block": 151863,
  "blocks_behind": 0,
  "backfill_done": true,
  "chain_id": 39438165
}
```

### `idx_stats`
Global system metrics, database size on disk, and RAM cache performance (`hits`, `misses`, `hit_rate`).

---

## 10. Standard EVM Pass-Through & In-Memory Cache

Any standard method not starting with `idx_` is automatically handled:

| Category | Methods | Handling |
| :--- | :--- | :--- |
| **Live State** | `eth_getBalance`, `eth_getTransactionCount`, `eth_call`, `eth_estimateGas` | Forwarded to Geth unchanged |
| **Broadcasting** | `eth_sendRawTransaction` | Forwarded to Geth |
| **Cached RPC** | `eth_getBlockByNumber`, `eth_getBlockByHash`, `eth_getTransactionByHash`, `eth_getTransactionReceipt` | **Cached in 64 MB RAM** once blocks are finalized |

---

## 11. Client SDK Code Snippets

### TypeScript / Node.js
```typescript
async function queryIndexer(method: string, params: any[] = []) {
  const res = await fetch("https://rpc.tanishq.fyi/apps/indexer/", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "CF-Access-Client-Id": process.env.CF_CLIENT_ID!,
      "CF-Access-Client-Secret": process.env.CF_CLIENT_SECRET!,
    },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
  });
  const data = await res.json();
  if (data.error) throw new Error(data.error.message);
  return data.result;
}

// Example usage:
const received = await queryIndexer("idx_received", [
  "0x6Cc9397c3B38739daCbfaA68EaD5F5D77Ba5F455",
  { window_secs: 604800 }
]);
console.log("Total Wei Received (7 days):", received.total_wei);
```

### Python
```python
import os
import requests

def call_indexer(method: str, params: list = None):
    headers = {
        "Content-Type": "application/json",
        "CF-Access-Client-Id": os.environ["CF_CLIENT_ID"],
        "CF-Access-Client-Secret": os.environ["CF_CLIENT_SECRET"],
    }
    payload = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or []}
    resp = requests.post("https://rpc.tanishq.fyi/apps/indexer/", headers=headers, json=payload)
    data = resp.json()
    if "error" in data:
        raise RuntimeError(data["error"]["message"])
    return data["result"]

# Example usage:
activity = call_indexer("idx_addressActivity", [
    "0x6Cc9397c3B38739daCbfaA68EaD5F5D77Ba5F455",
    {"direction": "in", "limit": 10}
])
print(activity["items"])
```

---

## 12. GraphQL endpoint

> **URL:** `https://rpc.tanishq.fyi/apps/graphql/` (`POST`, `{"query", "variables"}`; a browser `GET` shows a GraphiQL page)  
> **Auth:** the same Cloudflare Access service token as above. Without it the answer is a 302 to the Access login page.  
> **Engine use:** the GraphQL backend (`daemon/graphql.rs`, D153), picked with `POLICY_INDEXER_API=graphql`; JSON-RPC stays the default. Read from the live schema by introspection on 2026-11-20 (schema version 3, chain ID 39438166).

The same database as the JSON-RPC methods. Queries only: no mutations, no subscriptions.

### Conventions
* **Scalars:** `Address` (0x hex; any case in, EIP-55 checksummed out), `Hash` (32 bytes, 0x hex), `Wei` (exact decimal string).
* **Paging:** `first` (1 to 1000) and `after`; every connection has `items` and `pageInfo { nextCursor hasNextPage }`. Cursors look like `"4816:0"` (block, position).
* **`Range` input:** `fromBlock`, `toBlock`, `fromTime`, `toTime`, `windowSecs`, `finality` (`LATEST`, `SAFE`, `FINALIZED`). Block bounds and time bounds can't be mixed. Omitted: the whole indexed chain.
* **Enums are upper case:** `Order` `ASC`/`DESC`; `Direction` `IN`/`OUT`/`ANY`; `ActivityKind` `TX`/`TOKEN`/`WITHDRAWAL`/`CREATED`; `StatusFilter` `SUCCESS`/`FAILED`/`ANY`; `TokenKind` `ERC20`/`ERC721`.
* **Errors:** always HTTP 200. `errors[]` with `message`, `path` and `extensions.code` (`BAD_INPUT` for a bad argument, none for a query the schema rejects), **next to a partial `data`**, e.g. `{"data":{"account":null},"errors":[{"message":"limit must be between 1 and 1000",...}]}`. A client must treat any error as a failure.
* **No batching:** an array of queries is refused (`UnsupportedBatch`); several root fields with aliases in one query work.

### Root fields
| Field | Returns |
| :--- | :--- |
| `account(address)` | `Account` (any address, wallet or contract) |
| `transaction(hash)` | `Transaction` or null |
| `block(number \| at)` | `Block` by number, or the last block at or before a Unix time |
| `token(address)` | `Token` (`info`, `transfers`, `balanceOf`) |
| `pair(from, to)` | `Pair`: `forward` and `reverse` stats, `transactions` |
| `network` | `daily`, `topAccounts`, `topTokens`, `newContracts`, `gasPriceStats`, `mostExpensiveTransaction`, `stats` |
| `syncStatus` | `chainId indexedBlock nodeHead safeBlock finalizedBlock blocksBehind backfillDone secondsSinceLastBlock lastReorg { at depth forkBlock }` |

### `Account` fields (and their JSON-RPC method)
| Field | JSON-RPC |
| :--- | :--- |
| `summary` | `idx_addressSummary` |
| `activity(range, direction, kinds, status, counterparty, token, minValueWei, first, after, order)` | `idx_addressActivity` |
| `txCount(range)` | `idx_txCount` |
| `daily(days, fromTime, toTime, fillEmpty)` | `idx_addressDaily` |
| `counterparties(direction: Flow, sort, first, after)` | `idx_counterparties` |
| `spent(to, includeFees, range)` / `received(from, includeWithdrawals, range)` | `idx_spent` / `idx_received` |
| `spendByCounterparty(range, first, after)` | `idx_spendByCounterparty` |
| `wouldExceed(capWei, amountWei, to, range)` | `idx_wouldExceed` (default window 7 days) |
| `hasSentTo(to)` | `idx_hasSentTo` |
| `feesPaid(range)` / `mostExpensiveTransaction(range)` | `idx_feesPaid` / `idx_mostExpensiveTx` |
| `transaction(nonce)` | `idx_txByNonce` |
| `tokenTransfers(...)` / `tokenBalance(token, range)` | `idx_tokenTransfers` / `idx_tokenBalance` |
| `calls(selector, caller, status, ...)` / `contractsCreated(...)` | `idx_contractCalls` / (none) |

### Activity items
`activity.items` is a union: `TxActivity { direction roles transaction transfers }` (`direction` `IN`/`OUT`/`SELF`/`OTHER`; `roles` among `sender`, `recipient`, `created`, `token_sender`, `token_recipient`, `token_contract`; `transfers` are the account's token transfers in that transaction) or `WithdrawalActivity { withdrawal { blockNumber index timestamp validator amountWei account } }`. As in JSON-RPC, every ETH transfer is also listed as an ERC-20 transfer from `0xfffffffffffffffffffffffffffffffffffffffe` (EIP-7708).

The engine's query (`daemon/graphql.rs`), reshaped there into `idx_addressActivity`'s layout:
```graphql
query Activity($address: Address!, $range: Range, $kinds: [ActivityKind!], $first: Int, $after: String, $order: Order) {
  account(address: $address) {
    activity(range: $range, kinds: $kinds, first: $first, after: $after, order: $order) {
      items { __typename
        ... on TxActivity { direction roles
          transaction { hash blockNumber txIndex timestamp nonce valueWei type gasUsed gasPriceWei
                        priorityFeeWei feeWei status selector from { address } to { address }
                        createdContract { address } }
          transfers { blockNumber txIndex logIndex txHash timestamp kind amount nftId mint burn
                      token { address } from { address } to { address } } } }
      pageInfo { nextCursor hasNextPage } } } }
```
with `{"address": "0x…", "kinds": ["TX", "TOKEN"], "order": "ASC", "range": {"fromBlock": 64}, "first": 1000}`.
