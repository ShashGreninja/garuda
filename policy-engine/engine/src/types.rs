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
    Config(ConfigRequest),
    /// Declared intents (PIPELINE-OUTPUT section 3, status Parsed): validated in full, then
    /// answered `unsupported` until the engine implements them.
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

/// Intents whose shape is fixed but which the engine doesn't run yet. The fields are kept
/// so the handler that makes one live starts from validated data.
#[allow(dead_code)] // read when each intent goes live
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
        action: String,
        deposit: Option<String>,
        gas: Option<String>,
        /// `withdraw`: a decimal or `all`.
        amount: Option<String>,
        sweep_gas: bool,
    },
    TxControl {
        action: String,
        /// `stuck` or a transaction hash.
        target: String,
    },
    Network {
        action: String,
        network: String,
        rpc: Option<String>,
        url: Option<String>,
    },
    /// A recurring payment in an asset other than ETH (INADEQUACIES #57).
    Asset { asset: String },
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
            Declared::Asset { .. } => "recurring",
        }
    }

    /// What isn't supported yet, written by the engine from validated fields.
    pub fn message(&self) -> String {
        match self {
            Declared::Asset { asset } => {
                format!(
                    "recurring payments in {asset} are not supported yet; only ETH (one-off payments can use it)"
                )
            }
            other => format!("\"{}\" requests are not supported yet", other.intent()),
        }
    }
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
}

/// `intent: "config"`: changes the pipeline proposes to saved payees and tags. Nothing is
/// applied until the user approves them at `next` (D71).
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigRequest {
    pub changes: Vec<ConfigChange>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConfigChange {
    PayeeAdd {
        name: String,
        address: Address,
        tx_cap_wei: Option<U256>,
        weekly_cap_wei: Option<U256>,
    },
    /// `None` = leave unchanged, `Some(None)` = remove the cap, `Some(Some(x))` = set it.
    PayeeSetCap {
        name: String,
        tx_cap_wei: Option<Option<U256>>,
        weekly_cap_wei: Option<Option<U256>>,
    },
    PayeeRemove {
        name: String,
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
    /// Renames a saved payee; its caps, links and history stay with its address (D98).
    PayeeRename {
        name: String,
        new_name: String,
    },
    /// Renames a tag everywhere it is used (D98).
    TagRename {
        name: String,
        new_name: String,
    },
    /// Hides a tag from new payments; past payments keep it.
    TagRemove {
        name: String,
    },
    /// The wallet-wide caps of payer `name` (D98), as `PayeeSetCap`.
    WalletSetCap {
        name: String,
        tx_cap_wei: Option<Option<U256>>,
        weekly_cap_wei: Option<Option<U256>>,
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
    /// The asset per payment (`assets[i]`, uppercased; D101). Empty: every payment is ETH.
    /// A token payment's `amount_wei` is its amount written with 18 decimals; the engine
    /// rescales it to the token's own decimals.
    pub assets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Payment {
    pub payee: PayeeRef,
    pub amount_wei: U256,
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
    /// The pipeline's suggested tag per mandate (`tags[i]`); the card decides (D91, D99).
    pub tags: Vec<Option<String>>,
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
}

/// The single `payee` field, classified: `0x...` is an address, anything else a name.
#[derive(Debug, Clone, PartialEq)]
pub enum PayeeRef {
    Name(String),
    Address(Address),
}

/// A transaction with every name resolved and every cap number filled in.
/// This is the only thing `cast.rs` and `approval.rs` ever see.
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
    pub amount_wei: U256,
    pub tx_cap_wei: Option<U256>,
    pub weekly_cap_wei: Option<U256>,
    /// Rolling 7-day total to this payee on this chain, including this transaction.
    pub week_total_wei: U256,
    /// A token payment (D101). Then `amount_wei` is its ETH value at the Uniswap price,
    /// which is what the caps and the ledger count; `token.units` is what is sent.
    pub token: Option<TokenPay>,
    /// Non-empty only when the user overrode a cap with the policy password.
    pub cap_breaches: Vec<CapBreach>,
    /// The paying wallet's own caps (D98), over every payee together.
    pub wallet_tx_cap_wei: Option<U256>,
    pub wallet_weekly_cap_wei: Option<U256>,
    /// Rolling 7-day total from the wallet on this chain: what it paid, what its live
    /// mandates can still collect, and every payment of this request.
    pub wallet_week_total_wei: U256,
}

/// What a token payment sends, from the engine's token table (D101).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenPay {
    pub symbol: String,
    pub address: Address,
    pub decimals: u8,
    pub units: U256,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapKind {
    PerTx,
    Weekly,
    /// The wallet's per-payment cap (D98).
    WalletPerTx,
    /// The wallet's weekly cap, every payee together (D98).
    WalletWeekly,
}

impl CapKind {
    /// How the user is told which cap it is.
    pub fn label(self) -> &'static str {
        match self {
            CapKind::PerTx => "per-payment",
            CapKind::Weekly => "weekly",
            CapKind::WalletPerTx => "wallet per-payment",
            CapKind::WalletWeekly => "wallet weekly",
        }
    }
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
}
