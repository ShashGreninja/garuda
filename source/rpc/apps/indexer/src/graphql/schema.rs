//! The GraphQL schema: seven linked types (Account, Transaction, Block, Token, TokenTransfer,
//! Withdrawal, Network, plus Pair) over the indexer's `idx_*` reads. Every field runs one existing
//! read on the request's snapshot and decodes its JSON, so answers equal the JSON-RPC's.
//!
//! Conventions: `Range` for every time/block window; lists page with `first` (1-1000) / `after` and
//! return `items` + `pageInfo`; amounts are `Wei` (exact decimal strings).

use std::sync::Arc;

use async_graphql::{ComplexObject, Context, Enum, ErrorExtensions, InputObject, Object, SimpleObject, Union};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Map, Value};

use super::Snapshot;
use crate::api::params::ApiErr;

type Res<T> = async_graphql::Result<T>;

// ───────────────────────── plumbing ─────────────────────────

/// Run an `idx_*` read on the request's snapshot and decode its JSON into a GraphQL type.
pub(super) async fn fetch<T: DeserializeOwned>(ctx: &Context<'_>, method: &'static str, params: Value) -> Res<T> {
    let snap = ctx.data::<Arc<Snapshot>>()?;
    let v = snap.call(method, params).await.map_err(gql_err)?;
    serde_json::from_value(v).map_err(|e| async_graphql::Error::new(format!("internal: decoding {method}: {e}")))
}

fn gql_err(e: ApiErr) -> async_graphql::Error {
    let code = match &e {
        ApiErr::Params(_) => "BAD_INPUT",
        ApiErr::Range(_) => "OUT_OF_RANGE",
        ApiErr::NotReady => "NOT_READY",
        ApiErr::Unknown(_) | ApiErr::Internal(_) => "INTERNAL",
    };
    async_graphql::Error::new(e.message()).extend_with(|_, x| x.set("code", code))
}

/// The options object the `idx_*` reads take after their positional arguments.
#[derive(Default)]
struct Opts(Map<String, Value>);

impl Opts {
    fn set<T: Serialize>(mut self, k: &str, v: Option<T>) -> Self {
        if let Some(v) = v {
            self.0.insert(k.into(), json!(v));
        }
        self
    }
    fn range(mut self, r: &Option<Range>) -> Self {
        if let Some(r) = r {
            for (k, v) in [
                ("from_block", r.from_block),
                ("to_block", r.to_block),
                ("from_time", r.from_time),
                ("to_time", r.to_time),
                ("window_secs", r.window_secs),
            ] {
                if let Some(v) = v {
                    self.0.insert(k.into(), json!(v));
                }
            }
            if let Some(f) = r.finality {
                self.0.insert("finality".into(), json!(f));
            }
        }
        self
    }
    fn page(self, first: Option<i32>, after: Option<String>, order: Option<Order>) -> Self {
        self.set("limit", first).set("cursor", after).set("order", order)
    }
    fn value(self) -> Value {
        Value::Object(self.0)
    }
}

/// Cost of a list field: its children counted once per requested item.
fn list_cost(first: Option<i32>, child: usize) -> usize {
    first.unwrap_or(100).clamp(1, 1000) as usize * child.max(1)
}

// ───────────────────────── scalars ─────────────────────────

/// A 20-byte address, `0x…`. Any case accepted; returned EIP-55 checksummed.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Address(pub String);
async_graphql::scalar!(Address, "Address", "A 20-byte Ethereum address, 0x-prefixed hex. Returned EIP-55 checksummed.");

/// A 32-byte hash, `0x…`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Hash(pub String);
async_graphql::scalar!(Hash, "Hash", "A 32-byte hash, 0x-prefixed hex.");

/// An exact amount in wei, as a decimal string (never a float).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Wei(pub String);
async_graphql::scalar!(Wei, "Wei", "An exact amount in wei as a decimal string, e.g. \"1500000000000000000\".");

// ───────────────────────── inputs and enums ─────────────────────────

/// A window of blocks or of time (use one style, not both). Omitted: the whole indexed chain.
#[derive(InputObject, Clone, Default)]
pub struct Range {
    pub from_block: Option<i64>,
    pub to_block: Option<i64>,
    /// Unix seconds.
    pub from_time: Option<i64>,
    /// Unix seconds.
    pub to_time: Option<i64>,
    /// The last N seconds, e.g. 604800 for 7 days.
    pub window_secs: Option<i64>,
    /// Cap the window at the safe or finalized block.
    pub finality: Option<Finality>,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Finality {
    Latest,
    Safe,
    Finalized,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    Desc,
    Asc,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    In,
    Out,
    Any,
}

/// Money flow seen from the account: what it sent, or what it received.
#[derive(Enum, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Flow {
    Out,
    In,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusFilter {
    Success,
    Failed,
    Any,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Tx,
    Token,
    Withdrawal,
    Created,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CounterpartySort {
    Recent,
    Volume,
    Count,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TopBy {
    Txs,
    Sent,
    Received,
    Fees,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenSort {
    Transfers,
    UniqueRecipients,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TxResult {
    Success,
    Failed,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityDirection {
    In,
    Out,
    #[serde(rename = "self")]
    #[graphql(name = "SELF")]
    SelfTransfer,
    Other,
}

#[derive(Enum, Copy, Clone, Eq, PartialEq)]
pub enum TokenKind {
    #[graphql(name = "ERC20")]
    Erc20,
    #[graphql(name = "ERC721")]
    Erc721,
}

impl TokenKind {
    fn number(self) -> i64 {
        match self {
            TokenKind::Erc20 => 20,
            TokenKind::Erc721 => 721,
        }
    }
}

fn kind_de<'de, D: Deserializer<'de>>(d: D) -> Result<TokenKind, D::Error> {
    match i64::deserialize(d)? {
        721 => Ok(TokenKind::Erc721),
        _ => Ok(TokenKind::Erc20),
    }
}

fn kind_opt_de<'de, D: Deserializer<'de>>(d: D) -> Result<Option<TokenKind>, D::Error> {
    Ok(Option::<i64>::deserialize(d)?.map(|k| if k == 721 { TokenKind::Erc721 } else { TokenKind::Erc20 }))
}

// ───────────────────────── pages ─────────────────────────

#[derive(SimpleObject, Clone)]
pub struct PageInfo {
    /// Pass as `after` to get the next page.
    pub next_cursor: Option<String>,
    pub has_next_page: bool,
}

#[derive(Deserialize)]
struct RawPage<T> {
    items: Vec<T>,
    next_cursor: Option<String>,
}

macro_rules! connection {
    ($name:ident, $item:ty) => {
        #[derive(SimpleObject, Clone)]
        pub struct $name {
            pub items: Vec<$item>,
            pub page_info: PageInfo,
        }
        impl From<RawPage<$item>> for $name {
            fn from(p: RawPage<$item>) -> Self {
                $name { items: p.items, page_info: PageInfo { has_next_page: p.next_cursor.is_some(), next_cursor: p.next_cursor } }
            }
        }
    };
}

connection!(ActivityConnection, ActivityItem);
connection!(TransactionConnection, Transaction);
connection!(TransferConnection, TokenTransfer);
connection!(CounterpartyConnection, Counterparty);
connection!(SpendConnection, SpendItem);
connection!(TopTokenConnection, TopToken);
connection!(NewContractConnection, NewContract);

async fn page<C: From<RawPage<I>>, I: DeserializeOwned>(ctx: &Context<'_>, method: &'static str, params: Value) -> Res<C> {
    Ok(fetch::<RawPage<I>>(ctx, method, params).await?.into())
}

// ───────────────────────── entry points ─────────────────────────

pub struct Query;

#[Object]
impl Query {
    /// Any address: a wallet or a contract.
    async fn account(&self, address: Address) -> Account {
        Account { address }
    }

    /// A mined transaction by hash.
    async fn transaction(&self, ctx: &Context<'_>, hash: Hash) -> Res<Option<Transaction>> {
        fetch(ctx, "idx_tx", json!([hash])).await
    }

    /// A block by number, or the last block at or before a Unix timestamp (`at`). Give one.
    async fn block(&self, ctx: &Context<'_>, number: Option<i64>, at: Option<i64>) -> Res<Option<Block>> {
        block_by(ctx, number, at).await
    }

    /// An ERC-20 or ERC-721 token contract.
    async fn token(&self, address: Address) -> Token {
        Token { address }
    }

    /// ETH flow from one address to another.
    async fn pair(&self, from: Address, to: Address) -> Pair {
        Pair { from, to }
    }

    /// Network-wide statistics.
    async fn network(&self) -> Network {
        Network
    }

    /// How far the indexer has got, and the node's head / safe / finalized blocks.
    async fn sync_status(&self, ctx: &Context<'_>) -> Res<SyncStatus> {
        fetch(ctx, "idx_syncStatus", Value::Null).await
    }
}

async fn block_by(ctx: &Context<'_>, number: Option<i64>, at: Option<i64>) -> Res<Option<Block>> {
    let n = match (number, at) {
        (Some(n), None) => n,
        (None, Some(ts)) => match fetch::<Option<Seen>>(ctx, "idx_blockAtTime", json!([ts])).await? {
            Some(s) => s.block,
            None => return Ok(None),
        },
        _ => return Err(async_graphql::Error::new("give exactly one of `number` or `at`").extend_with(|_, x| x.set("code", "BAD_INPUT"))),
    };
    fetch(ctx, "idx_block", json!([n])).await
}

// ───────────────────────── Account ─────────────────────────

pub struct Account {
    pub address: Address,
}

#[Object]
impl Account {
    async fn address(&self) -> &Address {
        &self.address
    }

    /// Lifetime totals; null for an address never seen on chain.
    async fn summary(&self, ctx: &Context<'_>) -> Res<Option<AccountSummary>> {
        fetch(ctx, "idx_addressSummary", json!([self.address])).await
    }

    /// Everything that involved this account, newest first by default: transactions, token
    /// transfers, contract creations and beacon withdrawals.
    #[allow(clippy::too_many_arguments)]
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn activity(
        &self,
        ctx: &Context<'_>,
        range: Option<Range>,
        direction: Option<Direction>,
        kinds: Option<Vec<ActivityKind>>,
        status: Option<StatusFilter>,
        counterparty: Option<Address>,
        token: Option<Address>,
        min_value_wei: Option<Wei>,
        first: Option<i32>,
        after: Option<String>,
        order: Option<Order>,
    ) -> Res<ActivityConnection> {
        let o = Opts::default()
            .range(&range)
            .set("direction", direction)
            .set("kinds", kinds)
            .set("status", status)
            .set("counterparty", counterparty)
            .set("token", token)
            .set("min_value_wei", min_value_wei)
            .page(first, after, order);
        page::<_, ActivityItem>(ctx, "idx_addressActivity", json!([self.address, o.value()])).await
    }

    /// Plain transactions sent and received (token-only and withdrawal rows not counted).
    async fn tx_count(&self, ctx: &Context<'_>, range: Option<Range>) -> Res<TxCount> {
        fetch(ctx, "idx_txCount", json!([self.address, Opts::default().range(&range).value()])).await
    }

    /// One row per UTC day, oldest first (default: the last 30 days).
    #[graphql(complexity = "days.unwrap_or(30).clamp(1, 366) as usize * child_complexity")]
    async fn daily(
        &self,
        ctx: &Context<'_>,
        days: Option<i32>,
        from_time: Option<i64>,
        to_time: Option<i64>,
        fill_empty: Option<bool>,
    ) -> Res<Vec<AccountDay>> {
        let o = Opts::default().set("days", days).set("from_time", from_time).set("to_time", to_time).set("fill_empty", fill_empty);
        fetch(ctx, "idx_addressDaily", json!([self.address, o.value()])).await
    }

    /// Who this account sent ETH to (`OUT`) or received ETH from (`IN`), all time.
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn counterparties(
        &self,
        ctx: &Context<'_>,
        direction: Option<Flow>,
        sort: Option<CounterpartySort>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Res<CounterpartyConnection> {
        let o = Opts::default().set("direction", direction).set("sort", sort).page(first, after, None);
        page::<_, Counterparty>(ctx, "idx_counterparties", json!([self.address, o.value()])).await
    }

    /// ETH sent in successful transactions (optionally to one address), plus fees if asked.
    async fn spent(&self, ctx: &Context<'_>, to: Option<Address>, include_fees: Option<bool>, range: Option<Range>) -> Res<Spent> {
        let o = Opts::default().set("to", to).set("include_fees", include_fees).range(&range);
        fetch(ctx, "idx_spent", json!([self.address, o.value()])).await
    }

    /// ETH received in successful transactions (optionally from one address), plus withdrawals if asked.
    async fn received(
        &self,
        ctx: &Context<'_>,
        from: Option<Address>,
        include_withdrawals: Option<bool>,
        range: Option<Range>,
    ) -> Res<Received> {
        let o = Opts::default().set("from", from).set("include_withdrawals", include_withdrawals).range(&range);
        fetch(ctx, "idx_received", json!([self.address, o.value()])).await
    }

    /// ETH sent per recipient in the window, largest first.
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn spend_by_counterparty(
        &self,
        ctx: &Context<'_>,
        range: Option<Range>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Res<SpendConnection> {
        let o = Opts::default().range(&range).page(first, after, None);
        page::<_, SpendItem>(ctx, "idx_spendByCounterparty", json!([self.address, o.value()])).await
    }

    /// Would sending `amountWei` more break a cap of `capWei` over the window (default: 7 days)?
    async fn would_exceed(
        &self,
        ctx: &Context<'_>,
        cap_wei: Wei,
        amount_wei: Wei,
        to: Option<Address>,
        range: Option<Range>,
    ) -> Res<WouldExceed> {
        let o = Opts::default().set("to", to).range(&range);
        fetch(ctx, "idx_wouldExceed", json!([self.address, cap_wei, amount_wei, o.value()])).await
    }

    /// Has this account ever sent ETH successfully to `to`?
    async fn has_sent_to(&self, ctx: &Context<'_>, to: Address) -> Res<bool> {
        fetch(ctx, "idx_hasSentTo", json!([self.address, to])).await
    }

    /// Gas fees paid on transactions this account sent.
    async fn fees_paid(&self, ctx: &Context<'_>, range: Option<Range>) -> Res<FeesPaid> {
        fetch(ctx, "idx_feesPaid", json!([self.address, Opts::default().range(&range).value()])).await
    }

    /// The transaction this account sent with the highest fee.
    async fn most_expensive_transaction(&self, ctx: &Context<'_>, range: Option<Range>) -> Res<Option<Transaction>> {
        let o = Opts::default().set("address", Some(&self.address)).range(&range);
        fetch(ctx, "idx_mostExpensiveTx", json!([o.value()])).await
    }

    /// The transaction this account sent with a given nonce.
    async fn transaction(&self, ctx: &Context<'_>, nonce: i64) -> Res<Option<Transaction>> {
        fetch(ctx, "idx_txByNonce", json!([self.address, nonce])).await
    }

    /// ERC-20 and ERC-721 transfers in or out of this account.
    #[allow(clippy::too_many_arguments)]
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn token_transfers(
        &self,
        ctx: &Context<'_>,
        direction: Option<Direction>,
        kind: Option<TokenKind>,
        token: Option<Address>,
        range: Option<Range>,
        first: Option<i32>,
        after: Option<String>,
        order: Option<Order>,
    ) -> Res<TransferConnection> {
        let o = Opts::default()
            .set("direction", direction)
            .set("kind", kind.map(TokenKind::number))
            .set("token", token)
            .range(&range)
            .page(first, after, order);
        page::<_, TokenTransfer>(ctx, "idx_tokenTransfers", json!([self.address, o.value()])).await
    }

    /// This account's balance of one token, from indexed transfers.
    async fn token_balance(&self, ctx: &Context<'_>, token: Address, range: Option<Range>) -> Res<TokenBalance> {
        fetch(ctx, "idx_tokenBalance", json!([token, self.address, Opts::default().range(&range).value()])).await
    }

    /// Calls made to this account as a contract, optionally by 4-byte selector or caller.
    #[allow(clippy::too_many_arguments)]
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn calls(
        &self,
        ctx: &Context<'_>,
        selector: Option<String>,
        caller: Option<Address>,
        status: Option<StatusFilter>,
        range: Option<Range>,
        first: Option<i32>,
        after: Option<String>,
        order: Option<Order>,
    ) -> Res<TransactionConnection> {
        let o = Opts::default()
            .set("selector", selector)
            .set("caller", caller)
            .set("status", status)
            .range(&range)
            .page(first, after, order);
        page::<_, Transaction>(ctx, "idx_contractCalls", json!([self.address, o.value()])).await
    }

    /// Contracts this account deployed.
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn contracts_created(
        &self,
        ctx: &Context<'_>,
        range: Option<Range>,
        first: Option<i32>,
        after: Option<String>,
        order: Option<Order>,
    ) -> Res<NewContractConnection> {
        let o = Opts::default().set("creator", Some(&self.address)).range(&range).page(first, after, order);
        page::<_, NewContract>(ctx, "idx_newContracts", json!([o.value()])).await
    }
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct AccountSummary {
    pub is_contract: bool,
    pub first_seen: Seen,
    pub last_seen: Seen,
    pub next_nonce: i64,
    pub tx_out: i64,
    pub tx_in: i64,
    pub tx_failed: i64,
    pub wei_out: Wei,
    pub wei_in: Wei,
    pub fees_paid_wei: Wei,
    pub withdrawal_count: i64,
    pub withdrawals_wei: Wei,
    pub token_transfers_out: i64,
    pub token_transfers_in: i64,
    pub counterparties_out: i64,
    pub counterparties_in: i64,
}

/// A block number with its timestamp.
#[derive(SimpleObject, Deserialize, Clone)]
pub struct Seen {
    pub block: i64,
    pub timestamp: Option<i64>,
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct AccountDay {
    /// `YYYY-MM-DD`, UTC.
    pub day: String,
    pub tx_out: i64,
    pub tx_in: i64,
    pub tx_failed: i64,
    pub wei_out: Wei,
    pub wei_in: Wei,
    pub fees_wei: Wei,
    pub withdrawals_wei: Wei,
    pub token_transfers_out: i64,
    pub token_transfers_in: i64,
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct TxCount {
    pub total: i64,
    pub out: i64,
    #[serde(rename = "in")]
    #[graphql(name = "in")]
    pub inbound: i64,
}

#[derive(SimpleObject, Deserialize, Clone)]
#[graphql(complex)]
pub struct Counterparty {
    #[graphql(skip)]
    pub address: Address,
    pub tx_count: i64,
    pub total_wei: Wei,
    pub first_seen: Seen,
    pub last_seen: Seen,
}

#[ComplexObject]
impl Counterparty {
    async fn account(&self) -> Account {
        Account { address: self.address.clone() }
    }
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct Spent {
    pub total_wei: Wei,
    pub tx_count: i64,
    /// Only when `includeFees: true`.
    pub fees_wei: Option<Wei>,
    pub from_block: i64,
    pub to_block: i64,
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct Received {
    pub total_wei: Wei,
    pub tx_count: i64,
    /// Only when `includeWithdrawals: true`.
    pub withdrawals_wei: Option<Wei>,
}

#[derive(SimpleObject, Deserialize, Clone)]
#[graphql(complex)]
pub struct SpendItem {
    #[graphql(skip)]
    pub to: Address,
    pub total_wei: Wei,
    pub tx_count: i64,
    pub last_seen: Seen,
}

#[ComplexObject]
impl SpendItem {
    async fn account(&self) -> Account {
        Account { address: self.to.clone() }
    }
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct WouldExceed {
    pub exceeds: bool,
    pub current_wei: Wei,
    pub after_wei: Wei,
    pub remaining_wei: Wei,
    pub from_block: i64,
    pub to_block: i64,
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct FeesPaid {
    pub fees_wei: Wei,
    pub tx_count: i64,
    pub avg_gas_price_wei: Wei,
    pub avg_gas_used: i64,
}

// ───────────────────────── Activity ─────────────────────────

/// One activity entry: a transaction (with this account's transfers in it) or a withdrawal.
#[derive(Union, Deserialize, Clone)]
#[serde(tag = "kind")]
pub enum ActivityItem {
    #[serde(rename = "tx")]
    Tx(Box<TxActivity>),
    #[serde(rename = "withdrawal")]
    Withdrawal(WithdrawalActivity),
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct TxActivity {
    pub direction: ActivityDirection,
    /// How the account took part: sender, recipient, created, token_sender, token_recipient, token_contract.
    pub roles: Vec<String>,
    #[serde(rename = "tx")]
    pub transaction: Transaction,
    /// The token transfers in this transaction that involve the account.
    #[serde(rename = "token_transfers")]
    pub transfers: Vec<TokenTransfer>,
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct WithdrawalActivity {
    pub withdrawal: Withdrawal,
}

// ───────────────────────── Transaction ─────────────────────────

#[derive(SimpleObject, Deserialize, Clone)]
#[graphql(complex)]
pub struct Transaction {
    pub hash: Hash,
    #[serde(rename = "block")]
    pub block_number: i64,
    pub tx_index: i64,
    pub timestamp: i64,
    #[graphql(skip)]
    pub from: Address,
    #[graphql(skip)]
    pub to: Option<Address>,
    #[graphql(skip)]
    pub created_contract: Option<Address>,
    pub nonce: i64,
    pub value_wei: Wei,
    /// EIP-2718 type: 0 legacy, 1 access list, 2 EIP-1559, 3 blob, 4 set-code.
    #[serde(rename = "type")]
    #[graphql(name = "type")]
    pub tx_type: i64,
    pub gas_used: i64,
    pub gas_price_wei: Wei,
    pub priority_fee_wei: Option<Wei>,
    pub fee_wei: Wei,
    pub status: TxResult,
    /// First 4 bytes of the call data, if any.
    pub selector: Option<String>,
    #[serde(default)]
    #[graphql(skip)]
    pub token_transfers: Option<Vec<TokenTransfer>>,
}

#[ComplexObject]
impl Transaction {
    async fn from(&self) -> Account {
        Account { address: self.from.clone() }
    }
    async fn to(&self) -> Option<Account> {
        self.to.clone().map(|address| Account { address })
    }
    async fn created_contract(&self) -> Option<Account> {
        self.created_contract.clone().map(|address| Account { address })
    }
    async fn block(&self, ctx: &Context<'_>) -> Res<Option<Block>> {
        fetch(ctx, "idx_block", json!([self.block_number])).await
    }
    /// Every ERC-20/721 transfer in this transaction.
    async fn token_transfers(&self, ctx: &Context<'_>) -> Res<Vec<TokenTransfer>> {
        if let Some(t) = &self.token_transfers {
            return Ok(t.clone());
        }
        Ok(fetch::<Option<Transaction>>(ctx, "idx_tx", json!([self.hash])).await?.and_then(|t| t.token_transfers).unwrap_or_default())
    }
}

// ───────────────────────── Block ─────────────────────────

#[derive(SimpleObject, Deserialize, Clone)]
#[graphql(complex)]
pub struct Block {
    pub number: i64,
    pub hash: Hash,
    pub parent_hash: Hash,
    pub timestamp: i64,
    #[graphql(skip)]
    pub miner: Address,
    pub gas_used: i64,
    pub gas_limit: i64,
    pub base_fee_wei: Option<Wei>,
    pub blob_gas_used: Option<i64>,
    pub tx_count: i64,
    pub withdrawal_count: i64,
}

#[ComplexObject]
impl Block {
    async fn miner(&self) -> Account {
        Account { address: self.miner.clone() }
    }
    /// The block's transactions in position order (default ascending).
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn transactions(
        &self,
        ctx: &Context<'_>,
        first: Option<i32>,
        after: Option<String>,
        order: Option<Order>,
    ) -> Res<TransactionConnection> {
        let o = Opts::default().page(first, after, Some(order.unwrap_or(Order::Asc)));
        page::<_, Transaction>(ctx, "gql_blockTransactions", json!([self.number, o.value()])).await
    }
}

// ───────────────────────── Tokens ─────────────────────────

pub struct Token {
    pub address: Address,
}

#[Object]
impl Token {
    async fn address(&self) -> &Address {
        &self.address
    }
    /// Kind, name, symbol, decimals; null if the address never emitted a Transfer.
    async fn info(&self, ctx: &Context<'_>) -> Res<Option<TokenInfo>> {
        fetch(ctx, "idx_tokenInfo", json!([self.address])).await
    }
    /// Every transfer of this token.
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn transfers(
        &self,
        ctx: &Context<'_>,
        range: Option<Range>,
        first: Option<i32>,
        after: Option<String>,
        order: Option<Order>,
    ) -> Res<TransferConnection> {
        let o = Opts::default().range(&range).page(first, after, order);
        page::<_, TokenTransfer>(ctx, "idx_tokenActivity", json!([self.address, o.value()])).await
    }
    /// One holder's balance, from indexed transfers.
    async fn balance_of(&self, ctx: &Context<'_>, holder: Address, range: Option<Range>) -> Res<TokenBalance> {
        fetch(ctx, "idx_tokenBalance", json!([self.address, holder, Opts::default().range(&range).value()])).await
    }
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct TokenInfo {
    #[serde(deserialize_with = "kind_de")]
    pub kind: TokenKind,
    pub name: Option<String>,
    pub symbol: Option<String>,
    pub decimals: Option<i64>,
    pub first_seen: Seen,
    pub transfer_count: i64,
    pub metadata_loaded: bool,
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct TokenBalance {
    /// In the token's smallest unit (or a count of NFTs).
    pub balance: Wei,
    pub decimals: Option<i64>,
    #[serde(deserialize_with = "kind_opt_de")]
    pub kind: Option<TokenKind>,
    pub as_of_block: i64,
    /// False if more went out than came in (transfers the indexer couldn't see, e.g. a pre-mint).
    pub consistent: bool,
}

#[derive(SimpleObject, Deserialize, Clone)]
#[graphql(complex)]
pub struct TokenTransfer {
    #[serde(rename = "block")]
    pub block_number: i64,
    pub tx_index: i64,
    pub log_index: i64,
    pub tx_hash: Hash,
    pub timestamp: i64,
    #[serde(rename = "token")]
    #[graphql(skip)]
    pub token_address: Address,
    #[serde(deserialize_with = "kind_de")]
    pub kind: TokenKind,
    #[graphql(skip)]
    pub from: Address,
    #[graphql(skip)]
    pub to: Address,
    /// ERC-20 amount in the token's smallest unit.
    pub amount: Option<Wei>,
    /// ERC-721 token id.
    pub nft_id: Option<String>,
    pub mint: bool,
    pub burn: bool,
}

#[ComplexObject]
impl TokenTransfer {
    async fn token(&self) -> Token {
        Token { address: self.token_address.clone() }
    }
    async fn from(&self) -> Account {
        Account { address: self.from.clone() }
    }
    async fn to(&self) -> Account {
        Account { address: self.to.clone() }
    }
    async fn transaction(&self, ctx: &Context<'_>) -> Res<Option<Transaction>> {
        fetch(ctx, "idx_tx", json!([self.tx_hash])).await
    }
}

// ───────────────────────── Withdrawal ─────────────────────────

#[derive(SimpleObject, Deserialize, Clone)]
#[graphql(complex)]
pub struct Withdrawal {
    #[serde(rename = "block")]
    pub block_number: i64,
    pub index: i64,
    pub timestamp: i64,
    pub validator: i64,
    #[graphql(skip)]
    pub address: Address,
    pub amount_wei: Wei,
}

#[ComplexObject]
impl Withdrawal {
    async fn account(&self) -> Account {
        Account { address: self.address.clone() }
    }
}

// ───────────────────────── Pair ─────────────────────────

pub struct Pair {
    pub from: Address,
    pub to: Address,
}

#[derive(Deserialize)]
struct RawPair {
    a_to_b: Option<PairStats>,
    b_to_a: Option<PairStats>,
}

#[Object]
impl Pair {
    async fn from(&self) -> Account {
        Account { address: self.from.clone() }
    }
    async fn to(&self) -> Account {
        Account { address: self.to.clone() }
    }
    /// All-time successful ETH flow `from → to`; null if none.
    async fn forward(&self, ctx: &Context<'_>) -> Res<Option<PairStats>> {
        Ok(fetch::<RawPair>(ctx, "idx_pairSummary", json!([self.from, self.to])).await?.a_to_b)
    }
    /// All-time successful ETH flow `to → from`; null if none.
    async fn reverse(&self, ctx: &Context<'_>) -> Res<Option<PairStats>> {
        Ok(fetch::<RawPair>(ctx, "idx_pairSummary", json!([self.from, self.to])).await?.b_to_a)
    }
    /// Transactions sent `from → to`.
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn transactions(
        &self,
        ctx: &Context<'_>,
        range: Option<Range>,
        status: Option<StatusFilter>,
        first: Option<i32>,
        after: Option<String>,
        order: Option<Order>,
    ) -> Res<TransactionConnection> {
        let o = Opts::default().range(&range).set("status", status).page(first, after, order);
        page::<_, Transaction>(ctx, "idx_pairTxs", json!([self.from, self.to, o.value()])).await
    }
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct PairStats {
    pub tx_count: i64,
    pub total_wei: Wei,
    pub first_seen: Seen,
    pub last_seen: Seen,
}

// ───────────────────────── Network ─────────────────────────

pub struct Network;

#[derive(Deserialize)]
struct RawTopAddresses {
    by: String,
    from_day: String,
    to_day: String,
    items: Vec<TopAddress>,
    next_cursor: Option<String>,
}

#[Object]
impl Network {
    /// One row per UTC day, oldest first (default: the last 30 days).
    #[graphql(complexity = "days.unwrap_or(30).clamp(1, 366) as usize * child_complexity")]
    async fn daily(&self, ctx: &Context<'_>, days: Option<i32>, from_time: Option<i64>, to_time: Option<i64>) -> Res<Vec<NetworkDay>> {
        let o = Opts::default().set("days", days).set("from_time", from_time).set("to_time", to_time);
        fetch(ctx, "idx_networkDaily", json!([o.value()])).await
    }

    /// Most active accounts over whole UTC days (default: the last 7).
    #[allow(clippy::too_many_arguments)]
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn top_accounts(
        &self,
        ctx: &Context<'_>,
        by: Option<TopBy>,
        days: Option<i32>,
        from_time: Option<i64>,
        to_time: Option<i64>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Res<TopAccounts> {
        let o = Opts::default()
            .set("by", by)
            .set("days", days)
            .set("from_time", from_time)
            .set("to_time", to_time)
            .page(first, after, None);
        let r: RawTopAddresses = fetch(ctx, "idx_topAddresses", json!([o.value()])).await?;
        Ok(TopAccounts {
            by: r.by,
            from_day: r.from_day,
            to_day: r.to_day,
            items: r.items,
            page_info: PageInfo { has_next_page: r.next_cursor.is_some(), next_cursor: r.next_cursor },
        })
    }

    /// Tokens with the most transfers (or unique recipients) in the window.
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn top_tokens(
        &self,
        ctx: &Context<'_>,
        sort: Option<TokenSort>,
        kind: Option<TokenKind>,
        range: Option<Range>,
        first: Option<i32>,
        after: Option<String>,
    ) -> Res<TopTokenConnection> {
        let o = Opts::default().set("sort", sort).set("kind", kind.map(TokenKind::number)).range(&range).page(first, after, None);
        page::<_, TopToken>(ctx, "idx_topTokens", json!([o.value()])).await
    }

    /// Contracts deployed in the window.
    #[graphql(complexity = "list_cost(first, child_complexity)")]
    async fn new_contracts(
        &self,
        ctx: &Context<'_>,
        range: Option<Range>,
        first: Option<i32>,
        after: Option<String>,
        order: Option<Order>,
    ) -> Res<NewContractConnection> {
        let o = Opts::default().range(&range).page(first, after, order);
        page::<_, NewContract>(ctx, "idx_newContracts", json!([o.value()])).await
    }

    /// Gas price percentiles over the last N blocks (default 100) or a window.
    async fn gas_price_stats(
        &self,
        ctx: &Context<'_>,
        last_n_blocks: Option<i64>,
        percentiles: Option<Vec<i32>>,
        range: Option<Range>,
    ) -> Res<GasPriceStats> {
        let o = Opts::default().set("last_n_blocks", last_n_blocks).set("percentiles", percentiles).range(&range);
        let raw: RawGas = fetch(ctx, "idx_gasPriceStats", json!([o.value()])).await?;
        Ok(raw.into())
    }

    /// The transaction with the highest fee in the window.
    async fn most_expensive_transaction(&self, ctx: &Context<'_>, range: Option<Range>) -> Res<Option<Transaction>> {
        fetch(ctx, "idx_mostExpensiveTx", json!([Opts::default().range(&range).value()])).await
    }

    /// Row counts and database size.
    async fn stats(&self, ctx: &Context<'_>) -> Res<Stats> {
        fetch(ctx, "idx_stats", Value::Null).await
    }
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct NetworkDay {
    pub day: String,
    pub blocks: i64,
    pub tx_count: i64,
    pub tx_failed: i64,
    pub gas_used: i64,
    pub fees_wei: Wei,
    pub burned_wei: Wei,
    pub new_addresses: i64,
    pub new_contracts: i64,
    pub active_addresses: i64,
}

#[derive(SimpleObject, Clone)]
pub struct TopAccounts {
    pub by: String,
    pub from_day: String,
    pub to_day: String,
    pub items: Vec<TopAddress>,
    pub page_info: PageInfo,
}

#[derive(SimpleObject, Deserialize, Clone)]
#[graphql(complex)]
pub struct TopAddress {
    #[graphql(skip)]
    pub address: Address,
    /// A count for `TXS`, wei for `SENT`, `RECEIVED` and `FEES`.
    pub value: String,
}

#[ComplexObject]
impl TopAddress {
    async fn account(&self) -> Account {
        Account { address: self.address.clone() }
    }
}

#[derive(SimpleObject, Deserialize, Clone)]
#[graphql(complex)]
pub struct TopToken {
    #[serde(rename = "token")]
    #[graphql(skip)]
    pub token_address: Address,
    pub symbol: Option<String>,
    #[serde(deserialize_with = "kind_de")]
    pub kind: TokenKind,
    pub transfers: i64,
    pub unique_recipients: i64,
}

#[ComplexObject]
impl TopToken {
    async fn token(&self) -> Token {
        Token { address: self.token_address.clone() }
    }
}

#[derive(SimpleObject, Deserialize, Clone)]
#[graphql(complex)]
pub struct NewContract {
    #[graphql(skip)]
    pub contract: Address,
    #[graphql(skip)]
    pub creator: Address,
    pub tx_hash: Hash,
    #[serde(rename = "block")]
    pub block_number: i64,
    pub timestamp: i64,
}

#[ComplexObject]
impl NewContract {
    async fn contract(&self) -> Account {
        Account { address: self.contract.clone() }
    }
    async fn creator(&self) -> Account {
        Account { address: self.creator.clone() }
    }
    async fn transaction(&self, ctx: &Context<'_>) -> Res<Option<Transaction>> {
        fetch(ctx, "idx_tx", json!([self.tx_hash])).await
    }
}

#[derive(Deserialize)]
struct RawGas {
    from_block: i64,
    to_block: i64,
    tx_count: i64,
    effective_price_wei: Map<String, Value>,
    priority_fee_wei: Map<String, Value>,
    base_fee_wei: RawBase,
}

#[derive(Deserialize)]
struct RawBase {
    avg: Option<Wei>,
    latest: Option<Wei>,
}

#[derive(SimpleObject, Clone)]
pub struct GasPriceStats {
    pub from_block: i64,
    pub to_block: i64,
    pub tx_count: i64,
    pub effective_price: Vec<Percentile>,
    pub priority_fee: Vec<Percentile>,
    pub base_fee_avg_wei: Option<Wei>,
    pub base_fee_latest_wei: Option<Wei>,
}

#[derive(SimpleObject, Clone)]
pub struct Percentile {
    pub percentile: i32,
    /// Null when the window has no transactions.
    pub wei: Option<Wei>,
}

fn percentiles(m: Map<String, Value>) -> Vec<Percentile> {
    let mut v: Vec<Percentile> = m
        .into_iter()
        .filter_map(|(k, v)| {
            let p = k.strip_prefix('p')?.parse().ok()?;
            Some(Percentile { percentile: p, wei: v.as_str().map(|s| Wei(s.to_string())) })
        })
        .collect();
    v.sort_by_key(|p| p.percentile);
    v
}

impl From<RawGas> for GasPriceStats {
    fn from(r: RawGas) -> Self {
        GasPriceStats {
            from_block: r.from_block,
            to_block: r.to_block,
            tx_count: r.tx_count,
            effective_price: percentiles(r.effective_price_wei),
            priority_fee: percentiles(r.priority_fee_wei),
            base_fee_avg_wei: r.base_fee_wei.avg,
            base_fee_latest_wei: r.base_fee_wei.latest,
        }
    }
}

// ───────────────────────── status ─────────────────────────

#[derive(SimpleObject, Deserialize, Clone)]
pub struct SyncStatus {
    pub chain_id: u64,
    pub indexed_block: Option<i64>,
    pub node_head: u64,
    pub safe_block: u64,
    pub finalized_block: u64,
    pub blocks_behind: Option<u64>,
    pub backfill_done: bool,
    pub seconds_since_last_block: Option<i64>,
    pub last_reorg: Option<Reorg>,
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct Reorg {
    pub at: i64,
    pub depth: u64,
    pub fork_block: u64,
}

#[derive(SimpleObject, Deserialize, Clone)]
pub struct Stats {
    pub chain_id: u64,
    pub addresses: i64,
    pub blocks: i64,
    pub transactions: i64,
    pub token_transfers: i64,
    pub tokens: i64,
    pub withdrawals: i64,
    pub db_bytes: i64,
    pub schema_version: i64,
}
