# Testnet RPC & Indexer Documentation

> **Scope:** A self-contained testnet execution + consensus node (`geth` + `lighthouse`, defaulting to **Sepolia** with options for **Hoodi** and **Ephemery**) and a network-wide PostgreSQL indexer (`indexer-daemon` JSON-RPC and `indexer-graphql` read-only GraphQL), orchestrated by [`compose.yaml`](compose.yaml) (and [`compose.ephemery.yaml`](compose.ephemery.yaml)).
> Testnets only (`sepolia`, `hoodi`, `ephemery`). Every indexed answer comes from chain data in PostgreSQL (one schema per chain, `chain_<id>`); live state, mempool reads, and broadcasts are forwarded to Geth.

---

## 1. Stack Overview & Architecture

```
                         Clients / Applications / Scripts
                            │                            │
         JSON-RPC 2.0 (POST)│                            │ GraphQL (POST) / GraphiQL (GET /)
           127.0.0.1:9301   │                            │   127.0.0.1:9302
                            ▼                            ▼
┌───────────────────── indexer container ─────────────────────┐   ┌────── graphql container ──────┐
│  API (axum) — JSON-RPC router                               │   │  indexer-graphql (read-only)  │
│    idx_* methods (30) ──► Postgres read pool (indexer_reader)│   │  GraphiQL + query execution   │
│    tx/block lookups   ──► LRU response cache (64 MB) ─miss─┐│   │  (REPEATABLE READ snapshot)   │
│    anything else      ─────────────────────────────────────┴┼──►│  never talks to Geth          │
│                                                             │   └───────────────┬───────────────┘
│  Ingest pipeline                                            │                   │
│    head poll (2 s): eth_blockNumber + safe + finalized      │                   │
│    reset guard: chain id + genesis hash ─► chain_<id>       │                   │
│    fetcher: 4 concurrent batches × 25 blocks + receipts     │                   │
│    decoder: txs, ERC-20/721 Transfer logs, withdrawals      │                   │
│    writer: UNNEST batch inserts + appearances + rollups     │                   │
│    reorg guard: parent-hash check ─► fork ─► rollback       │                   │
│    token metadata: eth_call once per token when idle        │                   │
└──────────────────┬─────────────────────────────┬────────────┘                   │
                   │                             │                                │
     internal net  ▼                             │ http://geth:8545               │ internal net
        ┌─────────────────────┐                  ▼                                ▼
        │  indexer-db         │       ┌──────────────────────┐        ┌───────────────────────────┐
        │  Postgres 17        │◄──────┤  geth (EL client)    │◄──────►│  lighthouse (CL client)   │
        │  schema chain_<id>  │ (read)│  client-go / ephemery│  8551  │  lighthouse / ephemery    │
        │  volume indexer-pg  │       │  RPC :8545 / WS :8546│ (JWT) │  Beacon API 127.0.0.1:3500│
        └─────────────────────┘       └──────────────────────┘        └───────────────────────────┘
```

### Services in [`compose.yaml`](compose.yaml)

| Service | Image / Build | Host Ports | Role |
|---|---|---|---|
| `jwt-init` | `alpine:3.20` | — | One-shot container that generates a 32-byte Engine API JWT secret in the shared `jwt` volume (`/jwt/jwtsecret`) if missing |
| `geth` | `ethereum/client-go:stable` (or `pk910/ephemery-geth:latest` via `compose.ephemery.yaml`) | `127.0.0.1:8545` (HTTP), `127.0.0.1:8546` (WS), `30303/tcp+udp` (P2P) | Execution client (`eth`, `net`, `web3`, `txpool`) defaulting to `--sepolia`; Engine API on `8551` |
| `lighthouse` | `sigp/lighthouse:latest` (or `pk910/ephemery-lighthouse:latest` via `compose.ephemery.yaml`) | `127.0.0.1:3500` (Beacon HTTP), `9000/tcp+udp` (P2P) | Consensus client connected to `http://geth:8551` via `/jwt/jwtsecret` (checkpoint sync enabled by default on Sepolia) |
| `indexer` | `./apps/indexer` (`indexer-daemon`) | `127.0.0.1:9301` → `3000` | Ingest daemon, 30 `idx_*` JSON-RPC methods, response cache, and Geth pass-through |
| `graphql` | `./apps/indexer` (`indexer-graphql`) | `127.0.0.1:9302` → `3000` | Read-only GraphQL API and GraphiQL explorer over PostgreSQL |
| `indexer-db` | `postgres:17-alpine` | None (internal network `indexer-db` only) | PostgreSQL 17 storage with per-chain schemas (`chain_<chain_id>`) |

### Network Options & Starting Locally

**Sepolia (default):**
```sh
cd rpc
# Optional: set START_BLOCK to a recent Sepolia block to avoid backfilling from genesis
START_BLOCK=0 docker compose up -d --build
```

**Hoodi:**
```sh
cd rpc
NETWORK=hoodi CHECKPOINT_SYNC_URL=https://hoodi.beaconstate.ethstaker.cc docker compose up -d --build
```

**Ephemery (auto-resetting testnet):**
```sh
cd rpc
docker compose -f compose.yaml -f compose.ephemery.yaml up -d --build
```

> **Switching networks:** When switching between `sepolia`, `hoodi`, and `ephemery`, wipe or separate the `geth-data` and `lighthouse-data` volumes (`docker compose down -v`) so client databases from one chain do not conflict with another. The indexer detects a new chain ID automatically and creates `chain_<new_id>`.

Check Geth, Lighthouse, Indexer JSON-RPC, and GraphQL locally:

```sh
curl -s http://127.0.0.1:8545 -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"eth_chainId","params":[]}'

curl -s http://127.0.0.1:9301/health

curl -s http://127.0.0.1:9301/ -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"idx_syncStatus","params":[]}'

curl -s http://127.0.0.1:9302/ -H 'content-type: application/json' \
  -d '{"query":"{ syncStatus { chainId indexedBlock nodeHead safeBlock finalizedBlock blocksBehind backfillDone } }"}'
```

---

## 2. Node Limits & Network Lifecycle

| Constraint | Consequence |
|---|---|
| **Full node (`--syncmode=snap`, not archive)** | Blocks, transactions, receipts, and logs are available; live state (`eth_getBalance`, `eth_call`, `eth_getStorageAt`) exists only for ~128 recent blocks. `debug_trace*` and `trace_*` are not enabled, so internal contract-to-contract ETH transfers and factory-created contracts are not indexed. On long-lived testnets (Sepolia, Hoodi), set `START_BLOCK` if you do not need to backfill from genesis. |
| **Ephemery resets every 28 days** | When using `compose.ephemery.yaml`, each reset generates a new genesis and new chain ID (`39438000 + iteration`), restarting blocks at 0. `pk910/ephemery-geth` and `pk910/ephemery-lighthouse` wipe old chain state and pull the new genesis automatically; the indexer detects the change and drops old `chain_*` schemas. |
| **Container resource budgets** | `indexer`: 1 CPU / 512 MB; `graphql`: 0.5 CPU / 256 MB; `indexer-db`: 1 CPU / 512 MB. |
| **Non-standard events & mempool** | Only standard ERC-20/ERC-721 `Transfer(address,address,uint256)` receipt logs are decoded. Pending transactions are not stored; query the forwarded `txpool_*` methods on Geth. |

---

## 3. Ingest Pipeline, Reorgs, Resets & Cache

### Ingest (`src/ingest/`)
- **Data source:** `eth_getBlockByNumber(n, true)` and `eth_getBlockReceipts(n)`. Receipts already carry event logs, so token transfers require no extra `eth_getLogs` calls; beacon withdrawals come with the block body.
- **Backfill:** `FETCH_CONCURRENCY` (default `4`) concurrent JSON-RPC batches of `CHUNK_BLOCKS` (default `25`) blocks are fetched and written in one PostgreSQL transaction. On failure, the step retries after 5 seconds.
- **At head:** Polled every `POLL_MS` (default `2000` ms) with `CONFIRMATIONS=0`. Every row records its block number so queries can cap results with `finality` (`latest` | `safe` | `finalized`).
- **Token metadata:** `name`, `symbol`, and `decimals` are fetched once per token contract via `eth_call` when idle.

### Reorg Handling (`src/ingest/reorg.rs`)
1. Before writing a batch, the first block's `parent_hash` must equal the stored hash of the preceding block, and blocks within the batch must link sequentially.
2. On mismatch, or if the node head drops below the indexed tip, the indexer walks backwards up to 1024 blocks until stored and node hashes match at fork block `f`.
3. In one database transaction it deletes all rows above `f` (`blocks`, `transactions`, `token_transfers`, `withdrawals`, newly seen `addresses`/`tokens`, and `appearances`), recomputes affected `pairs`, token transfer counts, and `is_contract` flags, and rebuilds `address_daily` and `network_daily` for affected days using the same rollup code as ingest.
4. Cached Geth replies above `f` are evicted, and ingest resumes at `f + 1`.

### Ephemery Reset Handling
- Every chain uses its own PostgreSQL schema `chain_<chain_id>`. Chain ID and genesis hash are re-checked every `RESET_CHECK_EVERY` (default `15`) polls.
- On chain ID change, the indexer initializes the new `chain_<id>` schema and runs `DROP SCHEMA ... CASCADE` on prior `chain_*` schemas, and clears the response cache. If the same chain ID restarts with a different genesis hash, that schema is dropped and recreated.

### Response Cache (`src/api/cache.rs`)
The LRU cache stores Geth's raw JSON replies verbatim so cached responses are byte-for-byte identical to Geth:

| Method | Cache Key | Cached When |
|---|---|---|
| `eth_getTransactionByHash`, `eth_getTransactionReceipt` | method + lowercased hash | Result is non-null and block ≤ cache finality block |
| `eth_getBlockByHash(hash, full)` | method + hash + `full` | Block ≤ cache finality block |
| `eth_getBlockByNumber(n, full)` | method + number + `full` | `n` is numeric (never `latest`/`safe`/`finalized`) and ≤ cache finality block |
| `eth_getBlockReceipts(n \| hash)` | method + number or hash | Same as above |

- `CACHE_FINALITY=finalized` is the default (`safe` is optional).
- Bounded by `CACHE_MAX_BYTES` (default 64 MB); any single reply larger than 1/4 of the cache capacity is skipped.
- Reorgs drop entries above the fork block; resets clear the cache. Mixed batches forward only cache misses to Geth.

---

## 4. PostgreSQL Database Design (`src/db.rs`)

### Design Principles
1. **Address interning:** Each address is stored once in `addresses(id, addr)`; all other tables reference the integer `id`.
2. **Block number as time axis:** Time filters resolve to block ranges via `blocks(ts)`.
3. **Keyset-ordered primary keys:** `appearances(address_id, block, tx_index)` enables single range scans per address.
4. **Exact uint256 math:** Amounts use `NUMERIC(78,0)` (exact up to $10^{78} > 2^{256}$) and cross the wire as decimal text.
5. **Rollups maintained on write:** `address_daily`, `pairs`, and `network_daily` update atomically inside each batch transaction.
6. **Batched `UNNEST` writes:** Rust builds per-table column arrays and inserts batches in ~12 round trips.
7. **Writer vs. read-only API role:** The ingest writer owns `chain_<id>` and creates `DB_READER_ROLE` (`indexer_reader`) with `USAGE` + `SELECT` only. API pools configure `default_transaction_read_only = on` and a 15 s statement timeout, running each request inside a `REPEATABLE READ READ ONLY` snapshot.

### Schema Tables

| Table | Primary Key | Secondary Indexes | Contents |
|---|---|---|---|
| `meta` | `k` | — | `chain_id`, `genesis_hash`, `last_block`, `schema_version`, heads (`node_head`, `safe`, `finalized`, `heads_at`), last reorg |
| `addresses` | `id` | `addr` (unique), `first_block` | Address dictionary, `is_contract` flag |
| `blocks` | `number` | `ts` | `hash`, `parent_hash`, `ts`, `miner_id`, gas, base fee, blob gas, counts |
| `transactions` | `(block, tx_index)` | `hash` (unique), `(from_id, nonce)`, `(from_id, to_id, block)`, partial `(to_id, selector, block)`, partial `(block, tx_index)` where `created_id` is set | `from`/`to`/`created`, `nonce`, `value`, `type`, `gas_used`, effective gas price, priority fee, `fee`, `status`, 4-byte `selector` |
| `appearances` | `(address_id, block, tx_index)` | — | Role bitmask: `1` sender, `2` recipient, `4` created, `8` token sender, `16` token recipient, `32` token contract |
| `token_transfers` | `(block, log_index)` | `(token_id, block, log_index)` | ERC-20 `amount` or ERC-721 `nft_id`, `mint`/`burn` flags |
| `tokens` | `token_id` | partial on unchecked metadata | `kind` (`20`/`721`), `name`, `symbol`, `decimals`, `first_block`, `transfer_count` |
| `withdrawals` | `(block, idx)` | `(address_id, block)` | `validator`, `address_id`, `amount_gwei` |
| `address_daily` | `(address_id, day)` | `day` | Per UTC day: tx in/out/failed, wei in/out, fees, withdrawals, token transfers in/out |
| `pairs` | `(from_id, to_id)` | `(to_id, last_block)`, `(from_id, last_block)` | All-time successful ETH flow: count, total wei, first/last block |
| `network_daily` | `day` | — | Blocks, txs, failed, gas, fees, burned, new addresses, new contracts |

### Measured Performance (v2 Postgres Benchmark)
Measured in the `load` test (`10,000` blocks × `50` txs = `500,000` txs, `5,000` addresses, `100,000` ERC-20 transfers, `40,000` withdrawals) against Postgres 17 in Docker Desktop on Apple Silicon:
- **Backfill:** `21.7 s` (~`23,000` tx/s); database size `436 MB` (`871` bytes/tx).
- **Query latency (p50 over 30 calls on a 10,000+ tx address):** `idx_addressSummary`/`idx_pairSummary`/`idx_tx`/`idx_blockAtTime`/`idx_addressDaily` `0.5–2.0 ms`; `idx_addressActivity` `3.2–4.9 ms`; `idx_spent` (pair, 7d) `1.5 ms`; `idx_spent` (all sends, 1h / 7d) `1.6 ms / 11.6 ms`; `idx_wouldExceed` (1d) `7.8 ms`; `idx_topAddresses` (2d) `8.9 ms`.

---

## 5. JSON-RPC 2.0 API Reference (`indexer-daemon`, port `9301`)

- **Endpoint:** `POST http://127.0.0.1:9301/` (`Content-Type: application/json`, or your reverse-proxy URL such as `https://rpc.example/apps/indexer/`). Supports single requests and batch arrays.
- **Diagnostics:** `GET /` returns stats, sync state, and the method list; `GET /health` returns HTTP `200` once synced within 5 blocks of head (`503` while backfilling or behind).

### Request & Parameter Conventions
```json
{"jsonrpc": "2.0", "id": 1, "method": "idx_spent", "params": ["0xPayer...", {"window_secs": 604800}]}
```
Required parameters are positional; optional filters live in a trailing options object.

### Types
| Type | Format | Example |
|---|---|---|
| `Address` | `0x` + 40 hex (any case accepted; EIP-55 checksummed out) | `"0x52908400098527886E0F7030069857D2E4169EE7"` |
| `Hash` | `0x` + 64 hex | `"0x88df01..."` |
| `Wei` | Input: decimal string, `0x`-hex string, or integer. Output: decimal string | `"1500000000000000000"` |
| `Timestamp` | Unix seconds (integer) | `1763100000` |
| `Selector` | `0x` + 8 hex (4-byte calldata prefix) | `"0xa9059cbb"` |
| `Cursor` | Opaque string passed back via `next_cursor` | `"b1203:t4"` |

### Shared `[range]` and `[page]` Options
| Option | Type | Default | Meaning |
|---|---|---|---|
| `from_block` / `to_block` | int | genesis / head | Inclusive block bounds |
| `from_time` / `to_time` | Timestamp | — | Resolved to block bounds via `idx_blockAtTime`; do not mix with block bounds |
| `window_secs` | int | — | Shorthand for `from_time = now - window_secs` |
| `finality` | `"latest"` \| `"safe"` \| `"finalized"` | `"latest"` | Caps range at node safe or finalized block |
| `status` | `"success"` \| `"failed"` \| `"any"` | `"any"` on history lists | Filter by tx status (spending/pair totals always count successful txs only) |
| `limit` **[page]** | int (`1–1000`) | `100` | Page size |
| `cursor` **[page]** | Cursor | — | Resume from previous `next_cursor` |
| `order` **[page]** | `"desc"` \| `"asc"` | `"desc"` | Newest first or oldest first |

Paged results have the form `{"items": [...], "next_cursor": "..." | null}`.

### Shared Objects
- **`Tx`:** `{ hash, block, tx_index, timestamp, from, to, created_contract, nonce, value_wei, type, gas_used, gas_price_wei, priority_fee_wei, fee_wei, status ("success"|"failed"), selector }`
- **`TokenTransfer`:** `{ block, tx_index, log_index, tx_hash, timestamp, token, kind (20|721), from, to, amount (decimal string | null), nft_id (decimal string | null), mint, burn }`
- **`Withdrawal`:** `{ block, index, timestamp, validator, address, amount_wei }`

### JSON-RPC Error Codes
| Code | Meaning |
|---|---|
| `-32600` | Malformed request |
| `-32601` | Unknown method (forwarded methods never return this from the indexer; Geth may) |
| `-32602` | Bad params |
| `-32001` | Requested range is beyond the indexed head |
| `-32002` | Indexer not ready (no chain indexed yet) |
| `-32000` | Internal indexer error |
| `-32603` | Geth unreachable (forwarded methods only) |

### Catalog of 30 `idx_*` Methods

#### Address
1. **`idx_addressActivity(address, options?)`** `[range]` `[page]` — Unified feed of txs and withdrawals involving `address`. Extra options: `direction` (`"in"|"out"|"any"`), `kinds` (`["tx","token","withdrawal","created"]`), `counterparty`, `min_value_wei`, `token`. Returns `{"kind":"tx","direction":"out"|"in"|"self"|"other","roles":[...],"tx":Tx,"token_transfers":[TokenTransfer]}` or `{"kind":"withdrawal","direction":"in","withdrawal":Withdrawal}`.
2. **`idx_addressSummary(address)`** — Lifetime metrics for `address` (`first_seen`, `last_seen`, `tx_out`, `tx_in`, `tx_failed`, `wei_out`, `wei_in`, `fees_paid_wei`, `withdrawals_wei`, `withdrawal_count`, `token_transfers_in`, `token_transfers_out`, `next_nonce`, `counterparties_out`, `counterparties_in`), or `null` if unseen. (`next_nonce` is mined-only; use `eth_getTransactionCount(addr, "pending")` to send.)
3. **`idx_addressDaily(address, options?)`** — Daily UTC time-series (`days` default `30`, max `366`, or `from_time`/`to_time`, `fill_empty` default `true`). Returns `[{ day, tx_out, tx_in, tx_failed, wei_out, wei_in, fees_wei, withdrawals_wei, token_transfers_out, token_transfers_in }]`.
4. **`idx_counterparties(address, options?)`** `[page]` — Automatic address book from successful ETH transfers (`direction`: `"out"` | `"in"`, `sort`: `"recent"` | `"volume"` | `"count"`). Returns `{ address, tx_count, total_wei, first_seen, last_seen }`.
5. **`idx_txCount(address, options?)`** `[range]` — Returns `{ total, out, in }`.

#### Pair
6. **`idx_pairSummary(a, b)`** — Bidirectional all-time stats `{ a_to_b, b_to_a }` for successful ETH transfers.
7. **`idx_pairTxs(from, to, options?)`** `[range]` `[page]` — Page of `Tx` from `from` to `to`.
8. **`idx_hasSentTo(from, to)`** — Returns `true` or `false` for whether `from` has ever sent a successful ETH transfer to `to`.

#### Spending
9. **`idx_spent(payer, options?)`** `[range]` — Total ETH sent by `payer` (options: `to`, `include_fees`). Returns `{ total_wei, tx_count, fees_wei, from_block, to_block }`.
10. **`idx_received(address, options?)`** `[range]` — Total ETH received by `address` (options: `from`, `include_withdrawals`). Returns `{ total_wei, tx_count, withdrawals_wei }`.
11. **`idx_spendByCounterparty(payer, options?)`** `[range]` `[page]` — Payees ranked by ETH volume sent: `{ to, total_wei, tx_count, last_seen }`.
12. **`idx_wouldExceed(payer, cap_wei, amount_wei, options?)`** `[range]` — Pre-flight cap check (default `window_secs`: `604800`, optional `to`). Returns `{ exceeds, current_wei, after_wei, remaining_wei, from_block, to_block }`. Mined txs only; check `txpool_content` on Geth for mempool txs.

#### Transactions & Contracts
13. **`idx_tx(hash)`** — Returns `Tx` plus `token_transfers`, or `null` if not indexed.
14. **`idx_txByNonce(sender, nonce)`** — Finds mined `Tx` by `(sender, nonce)` (useful to detect replaced/sped-up txs).
15. **`idx_contractCalls(contract, options?)`** `[range]` `[page]` — Top-level calls to `contract` (options: `selector`, `caller`). Returns page of `Tx`.
16. **`idx_newContracts(options?)`** `[range]` `[page]` — Top-level contract deployments (option: `creator`). Returns `{ contract, creator, tx_hash, block, timestamp }`.

#### Tokens (ERC-20 & ERC-721)
17. **`idx_tokenTransfers(address, options?)`** `[range]` `[page]` — Token transfers involving `address` (options: `token`, `direction`, `kind` `20`|`721`). Returns page of `TokenTransfer`.
18. **`idx_tokenActivity(token, options?)`** `[range]` `[page]` — All transfers for `token`. Returns page of `TokenTransfer`.
19. **`idx_tokenInfo(token)`** — Returns `{ token, kind, name, symbol, decimals, first_seen, transfer_count, metadata_loaded }`, or `null`.
20. **`idx_tokenBalance(token, address, options?)`** `[range]` — Transfer-derived balance `{ balance, decimals, kind, as_of_block, consistent }`. For live/rebasing balances use `eth_call` → `balanceOf`.
21. **`idx_topTokens(options?)`** `[range]` `[page]` — Tokens ranked by `sort` (`"transfers"` | `"unique_recipients"`) and optional `kind` (`20` | `721`).

#### Gas & Fees
22. **`idx_feesPaid(address, options?)`** `[range]` — `{ fees_wei, tx_count, avg_gas_price_wei, avg_gas_used }` (includes reverted txs).
23. **`idx_gasPriceStats(options?)`** `[range]` — Historical gas distribution (options: `last_n_blocks` default `100`, `percentiles` default `[10, 50, 90]`). Returns `{ from_block, to_block, tx_count, effective_price_wei, base_fee_wei, priority_fee_wei }`.
24. **`idx_mostExpensiveTx(options?)`** `[range]` — Highest-fee `Tx` (optional `address`), or `null`.

#### Blocks & Network
25. **`idx_blockAtTime(timestamp)`** — `{ block, timestamp }` for the last block at or before `timestamp`, or `null`.
26. **`idx_block(number)`** — `{ number, hash, parent_hash, timestamp, miner, gas_used, gas_limit, base_fee_wei, blob_gas_used, tx_count, withdrawal_count }`.
27. **`idx_networkDaily(options?)`** — Per-UTC-day network stats (`days` default `30`, max `366`, or `from_time`/`to_time`).
28. **`idx_topAddresses(options?)`** `[page]` — Ranked over whole UTC days by `by` (`"sent"` | `"received"` | `"txs"` | `"fees"`).

#### Operations
29. **`idx_syncStatus()`** — `{ chain_id, indexed_block, node_head, safe_block, finalized_block, blocks_behind, backfill_done, last_reorg, seconds_since_last_block }`.
30. **`idx_stats()`** — `{ chain_id, addresses, blocks, transactions, token_transfers, tokens, withdrawals, db_bytes, schema_version, cache }`.

### Forwarded Geth Methods & Source Selection
Any non-`idx_*` JSON-RPC method (`eth_*`, `net_*`, `web3_*`, `txpool_*`) forwards to Geth (`http://geth:8545`), with finalized `eth_getTransactionByHash`, `eth_getTransactionReceipt`, `eth_getBlockByHash`, numbered `eth_getBlockByNumber`, and `eth_getBlockReceipts` served from the LRU cache on hits. WebSocket `eth_subscribe` is not forwarded by HTTP; connect directly to Geth WS (`ws://127.0.0.1:8546`).

| Task | Method | Source |
|---|---|---|
| Address activity history | `idx_addressActivity` | Indexer |
| 7-day spend / cap check | `idx_spent` / `idx_wouldExceed` | Indexer |
| Live ETH balance / nonce / send tx | `eth_getBalance` / `eth_getTransactionCount` / `eth_sendRawTransaction` | Geth |
| Just-sent receipt | `eth_getTransactionReceipt` | Geth (cached once final) |
| Live gas fee quote | `eth_feeHistory` / `eth_maxPriorityFeePerGas` | Geth |
| Pending mempool txs | `txpool_contentFrom` | Geth |

---

## 6. GraphQL API (`indexer-graphql`, port `9302`)

- **Endpoint:** `POST http://127.0.0.1:9302/` (`{"query", "variables"}`); `GET /` serves GraphiQL (disable with `GRAPHIQL=0`; honors a safe same-site `X-Forwarded-Prefix` header); `GET /health` returns HTTP `200` once a chain is present.
- **Database-only & read-only:** Logs in as `indexer_reader`, runs every query in one `REPEATABLE READ READ ONLY` snapshot (savepoint per field), and never calls Geth.
- **Limits:** Max depth `25`, max complexity `20,000`, 15 s PostgreSQL statement timeout, no batch arrays (`UnsupportedBatch`), no mutations or subscriptions.
- **Root fields:** `account(address)`, `transaction(hash)`, `block(number | at)`, `token(address)`, `pair(from, to)`, `network`, `syncStatus`.
- **Errors:** Always HTTP `200` with `errors[]` (`extensions.code`: `BAD_INPUT`, `OUT_OF_RANGE`, `NOT_READY`, `INTERNAL`) alongside partial `data`. Any non-empty `errors` array must be treated as a failure.

```bash
curl -s http://127.0.0.1:9302/ -H 'content-type: application/json' -d '{
  "query": "query($a: Address!) { account(address: $a) { spent(range: {windowSecs: 604800}) { totalWei txCount } activity(first: 5) { items { __typename ... on TxActivity { transaction { hash valueWei block { timestamp } } } } } } }",
  "variables": { "a": "0xf39Fd6e51aad88F6F4ce6aB8827279cffFb92266" }
}'
```

---

## 7. Client SDK Examples

For remote deployments behind an authenticating proxy, substitute your configured endpoint URL (for example `https://rpc.example/apps/indexer/`) and supply any required access headers; for local Compose usage, target `http://127.0.0.1:9301/` with no auth headers.

### TypeScript / Node.js
```typescript
const INDEXER_URL = process.env.INDEXER_URL ?? "http://127.0.0.1:9301/";

async function queryIndexer(method: string, params: unknown[] = []) {
  const res = await fetch(INDEXER_URL, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ jsonrpc: "2.0", id: 1, method, params }),
  });
  const data = await res.json();
  if (data.error) throw new Error(data.error.message);
  return data.result;
}
```

### Python
```python
import os
import requests

INDEXER_URL = os.environ.get("INDEXER_URL", "http://127.0.0.1:9301/")

def call_indexer(method: str, params: list | None = None):
    payload = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or []}
    resp = requests.post(INDEXER_URL, headers={"Content-Type": "application/json"}, json=payload)
    data = resp.json()
    if "error" in data:
        raise RuntimeError(data["error"]["message"])
    return data["result"]
```

---

## 8. Configuration & Testing

### Environment Variables (`compose.yaml` & `apps/indexer`)
| Variable | Default (`Config::default`) | Compose Value | Purpose |
|---|---|---|---|
| `NETWORK` (Compose) | — | `sepolia` | Testnet flag for `geth` (`--sepolia`, `--hoodi`) and `lighthouse` (`--network`) |
| `CHECKPOINT_SYNC_URL` (Compose) | — | `https://checkpoint-sync.sepolia.ethpandaops.io` | Checkpoint sync endpoint for Lighthouse |
| `RPC_URL` | `http://127.0.0.1:8545` | `http://geth:8545` (overridable) | Geth HTTP JSON-RPC |
| `DATABASE_URL` | `postgres://indexer@127.0.0.1:5432/indexer` | `postgres://indexer@indexer-db:5432/indexer` | Writer connection (owns `chain_<id>` schemas) |
| `DATABASE_READ_URL` | `DATABASE_URL` | `postgres://indexer_reader@indexer-db:5432/indexer` | Read-only API pool |
| `DB_READER_ROLE` | unset | `indexer_reader` | Role created and granted `USAGE` + `SELECT` by writer |
| `LISTEN_ADDR` | `0.0.0.0:3000` | `0.0.0.0:3000` | HTTP bind address |
| `CHUNK_BLOCKS` / `FETCH_CONCURRENCY` | `25` / `4` | `25` / `4` | Backfill batch size and concurrency |
| `POLL_MS` / `CONFIRMATIONS` / `START_BLOCK` | `2000` / `0` / `0` | `2000` / `0` / `${START_BLOCK:-0}` | Head polling, lag, start height |
| `CACHE_MAX_BYTES` / `CACHE_FINALITY` | `67108864` / `finalized` | `67108864` / `finalized` | Response cache size and finality cutoff |
| `RESET_CHECK_EVERY` | `15` | `15` | Polls between chain ID / genesis checks |
| `GRAPHIQL` (`indexer-graphql`) | `1` | `1` | Serve GraphiQL on `GET /` (`0` disables) |

### Running Indexer Tests (`rpc/apps/indexer`)
- **Unit tests (no database required):**
  ```sh
  cd rpc/apps/indexer && cargo test --lib
  ```
- **End-to-end & GraphQL integration tests (requires superuser PostgreSQL; each test creates and drops its own database and role):**
  ```sh
  docker run -d --name idx-pg-test -e POSTGRES_HOST_AUTH_METHOD=trust -p 127.0.0.1:55432:5432 postgres:17-alpine
  cd rpc/apps/indexer
  TEST_DATABASE_URL=postgres://postgres@127.0.0.1:55432/postgres cargo test
  TEST_DATABASE_URL=postgres://postgres@127.0.0.1:55432/postgres cargo test --release --test load -- --ignored --nocapture
  ```
