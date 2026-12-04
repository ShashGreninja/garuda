//! Shared contract between f010201 (policy core) and f010202 (execution + approval).
//! Changing anything here affects both branches: tell the other side first.

use alloy_primitives::{Address, U256};
use serde::Serialize;

/// What a pipeline output asks for, after parsing and validation (see `input/`).
/// The variant comes from the file's `intent`; screens and policy branch on the variant,
/// never on the intent string.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Pay(PayRequest),
    Recurring(RecurringRequest),
    /// `directory` (named `config` before D135): saved payees, their caps and tags.
    Directory(DirectoryRequest),
    /// `request`: ask someone to pay the user. Sends and signs nothing.
    PaymentRequest(PaymentRequest),
    /// The intents in `Declared`: Parsed ones (validated in full, then answered `unsupported`
    /// until the engine implements them) and the ones the daemon runs from their raw fields.
    Declared(Declared),
    /// Reads: answered without a card or the busy lock.
    Read(ReadRequest),
}

/// A pipeline output after the envelope fields are taken off: the request, when the user
/// asked for it, and the metadata the engine stores but never acts on.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub request: Request,
    /// Unix seconds UTC, from the pipeline (`requested_at`).
    pub requested_at: u64,
    /// `(id, value)` pairs from `meta`; values are text (a JSON scalar or list as written).
    pub meta: Vec<(u16, String)>,
}

/// Intents parsed into their validated fields. `swap` and the `unsupported` markers below
/// aren't run yet; `mandate`, `deposit`, `tx_control`, `network`, `wallet`, `settings` and
/// `preferences` are Live (the `admin` ops before D135).
#[allow(dead_code)] // `swap`'s fields are read when it goes live
#[derive(Debug, Clone, PartialEq)]
pub enum Declared {
    Swap {
        payer: String,
        sell: String,
        buy: String,
        /// True: `amount` is what is sold; false: what is bought.
        exact_sell: bool,
        amount: String,
    },
    Mandate {
        payer: String,
        action: String,
        /// A payee name/address, or `#<id>`. Empty for `revoke`.
        mandates: Vec<String>,
        pay_missed: bool,
    },
    Deposit {
        payer: String,
        /// `fund`, `withdraw` or `rotate`.
        action: String,
        deposit: Option<String>,
        gas: Option<String>,
        /// `withdraw`: a decimal or `all`.
        amount: Option<String>,
        sweep_gas: bool,
    },
    TxControl {
        /// `speed_up`, `cancel` or `clear_pending`.
        action: String,
        /// `stuck` or a transaction hash; `None` for `clear_pending` only.
        target: Option<String>,
    },
    Network {
        action: String,
        network: String,
        rpc: Option<String>,
        url: Option<String>,
    },
    /// Add a wallet from a keystore the user picks, or create one (D105). Only the name comes
    /// from the request: the file, the passwords and the key never do.
    Wallet { action: String, name: String },
    /// `change_password`, `allow_reads` or `deny_reads` (D135). Never a `sequence` step.
    Settings { action: String },
    /// Saved defaults (D135); `None` leaves one as it is, at least one is `Some`.
    Preferences {
        /// `A`, `B`, `B.1`, `B.2` or `ask`.
        batch_mode: Option<String>,
        /// `7702`, `batch_payer` or `ask`.
        recurring_method: Option<String>,
        watchdog: Option<bool>,
        /// `economy`, `normal` or `express` (D142).
        speedup_limit: Option<String>,
        /// Tor for chain traffic, RPC and indexer (D154); off needs the policy password.
        tor: Option<bool>,
        /// `allow`, `password` or `block` (D206); towards `allow` needs the policy password.
        unsaved_payees: Option<String>,
        /// 0 (off) to 168 (D207); shorter needs the policy password.
        payee_cooloff_hours: Option<u64>,
    },
    /// A `directory` request holding a change kind that is declared but not live.
    DirectoryChange { change: &'static str },
    /// A payment in an asset the engine doesn't list (`TOKENS`).
    Asset { asset: String },
    /// A recurring payment in anything but ETH (D188).
    RecurringAsset { asset: String },
    /// Suggested tags on a `recurring` request (its cycles aren't tagged yet).
    RecurringTags,
    /// A payment request in an asset the engine doesn't list.
    RequestAsset { asset: String },
}

impl Declared {
    /// The intent (or part of one) that isn't supported, for `done.data.intent`.
    pub fn intent(&self) -> &'static str {
        match self {
            Declared::Swap { .. } => "swap",
            Declared::Mandate { .. } => "mandate",
            Declared::Deposit { .. } => "deposit",
            Declared::TxControl { .. } => "tx_control",
            Declared::Network { .. } => "network",
            Declared::Wallet { .. } => "wallet",
            Declared::Settings { .. } => "settings",
            Declared::Preferences { .. } => "preferences",
            Declared::DirectoryChange { .. } => "directory",
            Declared::Asset { .. } => "pay",
            Declared::RecurringTags | Declared::RecurringAsset { .. } => "recurring",
            Declared::RequestAsset { .. } => "request",
        }
    }

    /// What isn't supported yet, written by the engine from validated fields.
    pub fn message(&self) -> String {
        match self {
            Declared::DirectoryChange { change } => {
                format!("the directory change \"{change}\" is not supported yet")
            }
            Declared::Asset { asset } => {
                format!("paying in {asset} is not supported; only ETH, {}", tokens())
            }
            Declared::RecurringAsset { asset } => {
                format!("recurring payments in {asset} are not supported yet; only ETH")
            }
            Declared::RecurringTags => {
                "tags on recurring payments are not supported yet; send null tags".into()
            }
            Declared::RequestAsset { asset } => {
                format!(
                    "requesting {asset} is not supported; only ETH, {}",
                    tokens()
                )
            }
            other => format!("\"{}\" requests are not supported yet", other.intent()),
        }
    }
}

/// The tokens the engine pays with, for messages: "USDC, USDT".
fn tokens() -> String {
    TOKENS
        .iter()
        .map(|t| t.symbol)
        .collect::<Vec<_>>()
        .join(", ")
}

/// A read intent.
#[derive(Debug, Clone, PartialEq)]
pub enum ReadRequest {
    /// The wallet's state, by section (empty = all), optionally narrowed to some payees.
    Status {
        sections: Vec<String>,
        payees: Vec<PayeeRef>,
    },
    /// History rows: `query log`'s filters.
    History(engine_proto::Query),
    /// One SELECT over the history tables: `query sql`.
    Insight { sql: String },
    /// An exchange rate (declared: answered `unsupported` for now).
    Rate {
        base: String,
        quote: String,
        amount: Option<String>,
    },
    /// Transfers into and out of the user's wallets from the Ephemery indexer, including ones
    /// the history lacks (D145). `direction`: `in`, `out` or `all`; empty `wallets`: all.
    Activity {
        wallets: Vec<String>,
        direction: String,
        counterparty: Option<PayeeRef>,
        unsynced: bool,
        /// `7d`, `24h`, `30m`, `2w` or `YYYY-MM-DD`: transfers from then on.
        since: Option<String>,
        limit: u32,
    },
}

/// `intent: "directory"` (`config` before D135): changes the pipeline proposes to saved
/// payees and tags. Nothing is applied until the user approves them on a confirm (D71).
#[derive(Debug, Clone, PartialEq)]
pub struct DirectoryRequest {
    pub changes: Vec<DirectoryChange>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DirectoryChange {
    PayeeAdd {
        name: String,
        address: Address,
        tx_cap_wei: Option<U256>,
        weekly_cap_wei: Option<U256>,
        /// The ENS name the address was looked up from, kept with the payee (D106).
        ens: Option<String>,
        /// USDC caps in 10^-6 USDC (D187), set together with the ETH caps of the same kind.
        usdc_tx_cap: Option<U256>,
        usdc_weekly_cap: Option<U256>,
        /// USDT caps in 10^-6 USDT (D188), the same rule as USDC.
        usdt_tx_cap: Option<U256>,
        usdt_weekly_cap: Option<U256>,
    },
    /// `payee_add` with `ens` instead of `address`: the daemon looks it up on Sepolia and
    /// turns it into a `PayeeAdd` before the confirm (D106).
    PayeeAddEns {
        name: String,
        ens: String,
        tx_cap_wei: Option<U256>,
        weekly_cap_wei: Option<U256>,
        usdc_tx_cap: Option<U256>,
        usdc_weekly_cap: Option<U256>,
        usdt_tx_cap: Option<U256>,
        usdt_weekly_cap: Option<U256>,
    },
    /// `None` = leave unchanged, `Some(None)` = remove the cap, `Some(Some(x))` = set it.
    PayeeSetCap {
        name: String,
        tx_cap_wei: Option<Option<U256>>,
        weekly_cap_wei: Option<Option<U256>>,
        /// In 10^-6 USDC (D187).
        usdc_tx_cap: Option<Option<U256>>,
        usdc_weekly_cap: Option<Option<U256>>,
        /// In 10^-6 USDT (D188).
        usdt_tx_cap: Option<Option<U256>>,
        usdt_weekly_cap: Option<Option<U256>>,
    },
    PayeeRemove {
        name: String,
    },
    /// A wallet's own limits (D205), `name` a saved wallet; the same `None` / `Some(None)` /
    /// `Some(Some(x))` as `PayeeSetCap`.
    WalletSetCap {
        name: String,
        tx_cap_wei: Option<Option<U256>>,
        weekly_cap_wei: Option<Option<U256>>,
        usdc_tx_cap: Option<Option<U256>>,
        usdc_weekly_cap: Option<Option<U256>>,
        usdt_tx_cap: Option<Option<U256>>,
        usdt_weekly_cap: Option<Option<U256>>,
    },
    TagAdd {
        name: String,
    },
    /// Tag every payment to `payee` with `tag` by default (the card can still change it).
    TagLink {
        payee: PayeeRef,
        tag: String,
    },
    TagUnlink {
        payee: PayeeRef,
    },
    /// Hides a tag from new payments; past payments keep it (D135; an `admin` op before).
    TagRemove {
        name: String,
    },
}

/// `intent: "pay"`: one payer, one or more one-off payments (distinct payees).
#[derive(Debug, Clone, PartialEq)]
pub struct PayRequest {
    /// Wallet name, looked up in the payer list.
    pub payer: String,
    pub payments: Vec<Payment>,
    /// The pipeline's suggested tag per payment (`tags[i]`), `None` for no suggestion. The
    /// card shows the default (a linked tag wins) and the user can change it.
    pub tags: Vec<Option<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Payment {
    pub payee: PayeeRef,
    /// In `asset`'s smallest unit: wei for ETH, 10^-6 for USDC (D187).
    pub amount_wei: U256,
    pub asset: Asset,
}

/// An ERC-20 the engine can pay (D187): its symbol and decimals. Where it lives on each
/// network is `cast::token_address`; a network with none answers `unsupported`.
#[derive(Debug, PartialEq, Eq)]
pub struct Token {
    pub symbol: &'static str,
    pub decimals: u8,
}

/// Circle's USDC: 6 decimals on every chain.
pub static USDC: Token = Token {
    symbol: "USDC",
    decimals: 6,
};

/// Tether's USDT: 6 decimals (D188).
pub static USDT: Token = Token {
    symbol: "USDT",
    decimals: 6,
};

/// Every token the engine knows. Anything else is `unsupported`.
pub static TOKENS: [&Token; 2] = [&USDC, &USDT];

/// What a payment moves (D187). Amounts travel in its smallest unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Asset {
    #[default]
    Eth,
    Token(&'static Token),
}

impl Asset {
    /// `ETH`, or a known token's symbol (any case). `None` for anything else.
    pub fn parse(symbol: &str) -> Option<Asset> {
        let s = symbol.trim().to_ascii_uppercase();
        if s == "ETH" {
            return Some(Asset::Eth);
        }
        TOKENS
            .iter()
            .find(|t| t.symbol == s)
            .map(|t| Asset::Token(t))
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Asset::Eth => "ETH",
            Asset::Token(t) => t.symbol,
        }
    }

    pub fn decimals(self) -> u8 {
        match self {
            Asset::Eth => 18,
            Asset::Token(t) => t.decimals,
        }
    }

    pub fn is_eth(self) -> bool {
        self == Asset::Eth
    }

    /// `units` as an exact decimal with the symbol: `1.5 USDC`, `0.01 ETH`.
    pub fn show(self, units: U256) -> String {
        format!(
            "{} {}",
            crate::input::fmt_units(units, usize::from(self.decimals())),
            self.symbol()
        )
    }

    /// `units` as an exact decimal, no symbol.
    pub fn plain(self, units: U256) -> String {
        crate::input::fmt_units(units, usize::from(self.decimals()))
    }
}

/// A stored amount with its unit: `0.5 ETH` (wei, `symbol` `None`) or `20 USDT` (a token's
/// smallest unit). A symbol the engine doesn't list is printed in raw units.
pub fn display(units: U256, symbol: Option<&str>) -> String {
    match symbol.map(Asset::parse) {
        None => Asset::Eth.show(units),
        Some(Some(a)) => a.show(units),
        Some(None) => format!("{units} (raw units of {})", symbol.unwrap_or_default()),
    }
}

/// Just the number of `display` ("20", "0.5").
pub fn amount(units: U256, symbol: Option<&str>) -> String {
    symbol
        .map_or(Some(Asset::Eth), Asset::parse)
        .map_or_else(|| units.to_string(), |a| a.plain(units))
}

/// `intent: "request"`. Nothing leaves the wallet either way.
#[derive(Debug, Clone, PartialEq)]
pub enum PaymentRequest {
    /// The user asks `counterparty` to pay `amount_wei` to their own wallet `wallet`.
    Create {
        /// The user's receiving wallet, looked up in the payer list.
        wallet: String,
        /// Who is asked: a saved payee name or an address.
        counterparty: PayeeRef,
        /// In `asset`'s smallest unit (D188).
        amount_wei: U256,
        /// ETH or a token in `TOKENS` (D188).
        asset: Asset,
    },
    /// The user says request `id` (the engine's number for it) was paid.
    MarkPaid { id: i64 },
    /// Close request `id` unpaid.
    Cancel { id: i64 },
}

/// `intent: "recurring"`. Parsed and validated, not executed yet (I10).
#[derive(Debug, Clone, PartialEq)]
pub struct RecurringRequest {
    pub payer: String,
    pub payments: Vec<RecurringPayment>,
    /// How the daemon pays it (`method`, D87): the payee collects, or the engine's executor
    /// pays from a deposit.
    pub method: RecurringMethod,
    /// `batch_payer` only: deposit this many cycles per payee now; `None` = the whole schedule.
    pub deposit_cycles: Option<u32>,
    /// `batch_payer` only: pay a cycle up to this many days early (0..=31).
    pub align_days: u8,
    /// `batch_payer` only: of the cycles overdue at a run, pay only the latest.
    pub skip_missed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecurringMethod {
    /// EIP-7702: the payer's account holds the mandates and each payee collects (D85).
    #[default]
    Eip7702,
    /// A RecurringPayer contract holds a deposit; the engine's executor key pays due cycles.
    BatchPayer,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecurringPayment {
    pub payee: PayeeRef,
    pub amount_wei: U256,
    /// First payment date, a real calendar date in `YYYY-MM-DD` form.
    pub start: String,
    pub every: Every,
    /// Total number of payments, including the first. At least 1.
    pub count: u32,
    /// The most any single deduction for this payee may be. At least `amount_wei`.
    pub cap_wei: U256,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Every {
    Day,
    Week,
    Month,
    Days(u32),
    Months(u32),
}

/// The single `payee` field, classified: `0x...` is an address, anything else a name.
#[derive(Debug, Clone, PartialEq)]
pub enum PayeeRef {
    Name(String),
    Address(Address),
    /// An ASCII `.eth` name (`ens::name`), looked up on Sepolia only unless saved (D106).
    Ens(String),
}

/// A transaction with every name resolved and every cap number filled in.
/// This is the only thing `cast.rs` and the daemon's card builder ever see.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedTx {
    pub payer_name: String,
    pub payer_address: Address,
    /// Foundry keystore account name (`~/.foundry/keystores/<name>`), passed as `--account`.
    pub keystore_account: String,
    /// `None` for a one-off payee the user chose not to save.
    pub payee_name: Option<String>,
    pub payee_address: Address,
    /// True when the payee is in the saved payee list.
    pub payee_known: bool,
    /// What it pays (D187). The amount, caps and week total below are all in this asset's
    /// smallest unit: wei for ETH.
    pub asset: Asset,
    /// The token's contract on this network; `None` for ETH.
    pub token: Option<Address>,
    pub amount_wei: U256,
    pub tx_cap_wei: Option<U256>,
    pub weekly_cap_wei: Option<U256>,
    /// Rolling 7-day total to this payee on this chain, including this transaction.
    pub week_total_wei: U256,
    /// Non-empty only when the user overrode a cap with the policy password.
    pub cap_breaches: Vec<CapBreach>,
    /// What the rules beyond the payee's caps read (D204-D207): the wallet's limits, the rule
    /// for unsaved payees, the cool-off. Its default is the behaviour before them.
    pub policy: PolicyInputs,
    /// The rules (Cedar `@id`s) the user overrode with the policy password for this payment:
    /// a cap, a wallet limit, the unsaved-payee rule or the cool-off (D204). Recorded as
    /// `overridden` in the ledger and history.
    pub overrides: Vec<String>,
}

impl ResolvedTx {
    /// The user typed the policy password to let this payment past a rule.
    pub fn overridden(&self) -> bool {
        !self.overrides.is_empty() || !self.cap_breaches.is_empty()
    }
}

/// The user's rule for addresses that aren't saved payees (D206).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnsavedRule {
    /// Paid like any other, with the card's warning (the behaviour before D206).
    #[default]
    Allow,
    /// Each payment to one needs the policy password.
    Password,
    /// Never paid: saved payees only.
    Block,
}

impl UnsavedRule {
    pub const ALL: [UnsavedRule; 3] = [
        UnsavedRule::Allow,
        UnsavedRule::Password,
        UnsavedRule::Block,
    ];

    pub fn name(self) -> &'static str {
        match self {
            UnsavedRule::Allow => "allow",
            UnsavedRule::Password => "password",
            UnsavedRule::Block => "block",
        }
    }

    pub fn parse(s: &str) -> Option<UnsavedRule> {
        Self::ALL.into_iter().find(|r| r.name() == s)
    }
}

/// Inputs to the policy beyond the payee and its caps (D205-D207), in the payment's asset.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PolicyInputs {
    pub wallet_tx_cap_wei: Option<U256>,
    pub wallet_weekly_cap_wei: Option<U256>,
    /// Rolling 7 days from this wallet on this chain in this asset, to anyone, including this
    /// payment and the request's payments before it, and what its live mandates can collect.
    pub wallet_week_total_wei: U256,
    pub unsaved_rule: UnsavedRule,
    /// When the payee was saved (unix seconds); `None` for one saved before D207 or unsaved.
    pub payee_added_at: Option<u64>,
    /// The cool-off for new payees in seconds; 0 is off.
    pub cooloff_secs: u64,
    /// The time the decision is made at, for the cool-off.
    pub now: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapKind {
    PerTx,
    Weekly,
    /// The wallet's own limits (D205).
    WalletPerTx,
    WalletWeekly,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CapBreach {
    pub kind: CapKind,
    pub cap_wei: U256,
    /// The amount (PerTx) or the 7-day total including this transaction (Weekly).
    pub attempted_wei: U256,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Network {
    pub name: &'static str,
    pub chain_id: u64,
    pub rpc_url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Preflight {
    pub balance_wei: U256,
    pub gas_units: u64,
    /// Max fee per gas that `cast::send` signs with (an upper bound, not the price paid).
    pub gas_price_wei: U256,
    /// A token payment's token balance, in its smallest unit (D187); `None` for ETH.
    pub token_balance: Option<U256>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Receipt {
    pub tx_hash: String,
    pub block: u64,
    pub gas_used: u64,
    /// What the chain actually charged per gas. `None` when cast did not print it.
    pub gas_price_wei: Option<U256>,
    /// False when the transaction was mined but reverted.
    pub success: bool,
    /// The receipt JSON as the node or cast printed it, when it came from one (D103). Stored
    /// in the history's `receipts` table; never parsed again for policy.
    pub raw: Option<String>,
}
