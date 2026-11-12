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
}

/// `intent: "pay"`: one payer, one or more one-off payments (distinct payees).
#[derive(Debug, Clone, PartialEq)]
pub struct PayRequest {
    /// Wallet name, looked up in the payer list.
    pub payer: String,
    pub payments: Vec<Payment>,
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
    /// Non-empty only when the user overrode a cap with the policy password.
    pub cap_breaches: Vec<CapBreach>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CapKind {
    PerTx,
    Weekly,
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
