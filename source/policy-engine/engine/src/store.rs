//! development. store.json: password hash, payers, payees, never-ask list, spend ledger.
//!
//! Protected by running the engine as its own OS user (D29, D59, `scripts/setup-engine-user.sh`):
//! the file is 0600 in that user's home. Run as your login user, anything you run can edit it.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use alloy_primitives::{Address, U256};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

use crate::input;
use crate::types::{Receipt, ResolvedTx};

pub const WEEK_SECS: u64 = 7 * 24 * 60 * 60;

pub fn default_path() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME").ok_or_else(|| anyhow!("HOME is not set"))?)
            .join(".config"),
    };
    Ok(base.join("policy-engine").join("store.json"))
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Payer {
    pub name: String,
    pub address: Address,
    /// Foundry keystore account name (empty for a Ledger wallet).
    pub account: String,
    /// Locked (D226): nothing is signed for it, scheduled payments included, until the
    /// policy password unlocks it. Only `move_out` signs for a locked wallet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
    /// A Ledger hardware wallet (D227): its BIP-32 path. The key never leaves the device;
    /// there is no keystore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Payee {
    pub name: String,
    pub address: Address,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_cap_wei: Option<U256>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly_cap_wei: Option<U256>,
    /// The ENS name the address was looked up from when the payee was saved (D106). The
    /// address is never looked up again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ens: Option<String>,
    /// Caps in tokens, by symbol, in the token's smallest unit (D187). A payee with an ETH
    /// cap of a kind also has that kind for each token, and the reverse: the `directory`
    /// intent sets them together.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub token_caps: std::collections::BTreeMap<String, TokenCaps>,
    /// Being retired while a mandate still pays it (D140): its name can't be paid without the
    /// policy password, and it moves to `Data::retired` once its mandates are done.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retiring: Option<Retiring>,
}

/// One token's caps on a payee (D187), in the token's smallest unit.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TokenCaps {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx: Option<U256>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly: Option<U256>,
}

impl Payee {
    /// The per-payment and weekly caps for `asset`, in its smallest unit (D187).
    pub fn caps(&self, asset: crate::types::Asset) -> (Option<U256>, Option<U256>) {
        match asset {
            crate::types::Asset::Eth => (self.tx_cap_wei, self.weekly_cap_wei),
            crate::types::Asset::Token(t) => self
                .token_caps
                .get(t.symbol)
                .map_or((None, None), |c| (c.tx, c.weekly)),
        }
    }

    /// The first token missing a cap of a kind the payee has in ETH (D187): such a payee
    /// predates USDC, and paying it USDC would be uncapped. `None` when it is consistent.
    pub fn missing_token_cap(&self, asset: crate::types::Asset) -> Option<&'static str> {
        let (tx, weekly) = self.caps(asset);
        let missing = (self.tx_cap_wei.is_some() && tx.is_none())
            || (self.weekly_cap_wei.is_some() && weekly.is_none());
        (missing && !asset.is_eth()).then(|| asset.symbol())
    }
}

/// A live mandate needs no more than this many payments to finish: a payee retired with
/// fewer left waits for them all; one with more retires after the next and the user is asked
/// to cancel the mandate (D140).
pub const RETIRE_WAIT_CYCLES: u32 = 4;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Retiring {
    pub since: u64,
    pub mandates: Vec<RetiringMandate>,
}

/// One live mandate a retiring payee waits for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RetiringMandate {
    pub chain_id: u64,
    pub payer: Address,
    pub id: u64,
    /// Payments made when retiring began, and the mandate's total.
    pub paid_at: u32,
    pub count: u32,
    /// More than `RETIRE_WAIT_CYCLES` were left: done after one more payment, then cancelled.
    pub stop: bool,
}

/// A payee the user removed. Kept, never deleted, so a payment to its address is flagged on
/// the card (D140). Its name can be saved again, for another address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RetiredPayee {
    pub name: String,
    pub address: Address,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ens: Option<String>,
    pub retired_at: u64,
}

/// A mandate of a retired payee the user still has to cancel: the wallet shows its cancel
/// card when it next connects (D140). Dropped once the mandate is no longer live.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelDue {
    pub chain_id: u64,
    pub payer: Address,
    pub id: u64,
    pub payee: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    /// Written before broadcast. Counts toward the weekly cap: outcome unknown.
    Pending,
    Sent,
    /// Mined but reverted: no value moved, so it stops counting.
    Reverted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerEntry {
    pub id: u64,
    pub chain_id: u64,
    pub payee: Address,
    pub wei: U256,
    pub timestamp: u64,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_hash: Option<String>,
    pub overridden: bool,
    /// SHA-256 of the request this payment came from (the daemon's `submit`), for audit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// The history row written for the same payment (the daemon's pay flow), so settling
    /// one settles the other even before a hash exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_id: Option<String>,
    /// The token's symbol (D187); absent for ETH. `wei` is then in the token's smallest unit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// The wallet that paid it (D205). Absent on entries from before D205, which then count
    /// toward every wallet's limit: that can only overcount.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payer: Option<Address>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Data {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password_hash: Option<String>,
    #[serde(default)]
    pub payers: Vec<Payer>,
    #[serde(default)]
    pub payees: Vec<Payee>,
    /// Normalised names and lowercase addresses the user never wants the add-payee prompt for.
    #[serde(default)]
    pub never_ask: Vec<String>,
    #[serde(default)]
    pub ledger: Vec<LedgerEntry>,
    /// `settings` `allow_reads` / `deny_reads`: whether `query` answers.
    /// The legacy store omitted the field when off. Missing now enables wallet-owned reads.
    #[serde(default = "default_pipeline_reads")]
    pub pipeline_reads: bool,
    /// `preferences` `watchdog: false`: the daemon stops asking about stuck payments (D83). On by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watchdog_off: bool,
    /// `preferences` `tor: false`: chain traffic (RPC, indexer) goes direct instead of through
    /// the local Tor proxy (D185). Tor is on by default.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tor_off: bool,
    /// `preferences` `speedup_limit` (D139): `economy`, `normal` or `express`, the most a
    /// speed-up or cancel may raise the max fee (2x, 4x or 8x the first send's). Absent is
    /// normal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speedup_limit: Option<String>,
    /// RPC providers the user added (D92); the pinned networks' presets are not saved.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rpcs: Vec<Rpc>,
    /// The network the daemon uses and the provider picked for each; absent until the user
    /// picks one, the daemon's `--network` meanwhile (D92).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<Active>,
    /// Who can reach the socket (D93). Set only by `policy-engine access-mode` as the engine
    /// user (`setup-engine-user.sh`), never over the socket.
    #[serde(default, skip_serializing_if = "AccessMode::is_dev")]
    pub access_mode: AccessMode,
    /// Payees the user removed, oldest first (D140).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retired: Vec<RetiredPayee>,
    /// Mandates of retired payees waiting for the user's cancel (D140).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cancel_due: Vec<CancelDue>,
    /// A wallet's own spending limits (D205), by its lowercase `0x` address, so a renamed
    /// wallet keeps them. Absent: no limit beyond the payees' caps.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub wallet_caps: BTreeMap<String, WalletCaps>,
    /// `preferences` `unsaved_payees` (D206): `allow` (absent), `password` or `block`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsaved_payees: Option<String>,
    /// `preferences` `payee_cooloff_hours` (D207), in seconds; absent or 0 is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payee_cooloff_secs: Option<u64>,
    /// When each saved payee was saved (D207), unix seconds, by its lowercase `0x` address.
    /// A payee saved before D207 has none and is never cooling off.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub payee_added: BTreeMap<String, u64>,
}

/// A wallet's limits (D205): per payment and over a rolling week, in ETH (wei) and per token
/// (its smallest unit), like a payee's caps.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WalletCaps {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_cap_wei: Option<U256>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekly_cap_wei: Option<U256>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub token_caps: BTreeMap<String, TokenCaps>,
}

impl WalletCaps {
    /// The per-payment and weekly limits for `asset`, in its smallest unit.
    pub fn caps(&self, asset: crate::types::Asset) -> (Option<U256>, Option<U256>) {
        match asset {
            crate::types::Asset::Eth => (self.tx_cap_wei, self.weekly_cap_wei),
            crate::types::Asset::Token(t) => self
                .token_caps
                .get(t.symbol)
                .map_or((None, None), |c| (c.tx, c.weekly)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.tx_cap_wei.is_none() && self.weekly_cap_wei.is_none() && self.token_caps.is_empty()
    }
}

/// The lowercase `0x` key the address-keyed maps use.
pub fn key(a: Address) -> String {
    format!("{a:#x}")
}

/// A provider the user added. `url` may hold an API key: it is shown only through
/// `cast::redact`, and `Debug` prints it that way too.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rpc {
    pub network: String,
    pub name: String,
    pub url: String,
}

impl std::fmt::Debug for Rpc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rpc")
            .field("network", &self.network)
            .field("name", &self.name)
            .field("url", &crate::cast::redact(&self.url))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Active {
    pub network: String,
    /// Network name -> provider name. A network not listed uses its first provider.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub rpc: std::collections::BTreeMap<String, String>,
}

/// `dev`: the login is in `pe-clients`, so anything it runs can connect, and reads wait for
/// `allow reads` (D70). `setgid`: only the setgid `wallet` can connect, and reads are open.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum AccessMode {
    #[default]
    Dev,
    Setgid,
}

impl AccessMode {
    fn is_dev(&self) -> bool {
        *self == AccessMode::Dev
    }
}

impl Data {
    /// Whether `query` and the read intents answer: the user allowed pipeline reads, or only
    /// the setgid wallet can connect (D93).
    pub fn reads_open(&self) -> bool {
        self.pipeline_reads || self.access_mode == AccessMode::Setgid
    }

    pub fn payer(&self, name: &str) -> Option<&Payer> {
        self.payers.iter().find(|p| p.name == name)
    }

    pub fn payee_by_name(&self, name: &str) -> Option<&Payee> {
        self.payees.iter().find(|p| p.name == name)
    }

    pub fn payee_by_address(&self, address: Address) -> Option<&Payee> {
        self.payees.iter().find(|p| p.address == address)
    }

    /// The payee saved from this ENS name (D106).
    pub fn payee_by_ens(&self, ens: &str) -> Option<&Payee> {
        self.payees.iter().find(|p| p.ens.as_deref() == Some(ens))
    }

    /// The latest retired payee with this address (D140).
    pub fn retired_by_address(&self, address: Address) -> Option<&RetiredPayee> {
        self.retired.iter().rev().find(|p| p.address == address)
    }

    /// The latest retired payee with this name (D140).
    pub fn retired_by_name(&self, name: &str) -> Option<&RetiredPayee> {
        self.retired.iter().rev().find(|p| p.name == name)
    }

    /// Moves the payee called `name` to `retired` (D140). None when there is none.
    pub fn retire(&mut self, name: &str, now: u64) -> Option<RetiredPayee> {
        let i = self.payees.iter().position(|p| p.name == name)?;
        let p = self.payees.remove(i);
        let r = RetiredPayee {
            name: p.name,
            address: p.address,
            ens: p.ens,
            retired_at: now,
        };
        self.retired.push(r.clone());
        Some(r)
    }

    /// Sent + pending wei to `payee` on `chain_id` in the 7 days before `now`.
    pub fn week_total(&self, payee: Address, chain_id: u64, now: u64) -> U256 {
        self.week_total_of(payee, chain_id, crate::types::Asset::Eth, now)
    }

    /// The rolling 7-day total to `payee` in `asset` (D187): each asset counts on its own.
    /// A wallet's limits (D205), empty when it has none.
    pub fn wallet_caps_of(&self, payer: Address) -> WalletCaps {
        self.wallet_caps
            .get(&key(payer))
            .cloned()
            .unwrap_or_default()
    }

    /// The rule for unsaved payees (D206).
    pub fn unsaved_rule(&self) -> crate::types::UnsavedRule {
        (self.unsaved_payees.as_deref())
            .and_then(crate::types::UnsavedRule::parse)
            .unwrap_or_default()
    }

    /// Rolling 7-day total sent by `payer` on this chain in `asset`, to anyone (D205). An entry
    /// from before D205 has no payer and counts for every wallet.
    pub fn wallet_week_total(
        &self,
        payer: Address,
        chain_id: u64,
        asset: crate::types::Asset,
        now: u64,
    ) -> U256 {
        let sym = (!asset.is_eth()).then(|| asset.symbol());
        self.ledger
            .iter()
            .filter(|e| e.chain_id == chain_id && e.payer.is_none_or(|p| p == payer))
            .filter(|e| e.asset.as_deref() == sym)
            .filter(|e| e.status != Status::Reverted)
            .filter(|e| e.timestamp + WEEK_SECS > now)
            .fold(U256::ZERO, |sum, e| sum.saturating_add(e.wei))
    }

    pub fn week_total_of(
        &self,
        payee: Address,
        chain_id: u64,
        asset: crate::types::Asset,
        now: u64,
    ) -> U256 {
        let sym = (!asset.is_eth()).then(|| asset.symbol());
        self.ledger
            .iter()
            .filter(|e| e.payee == payee && e.chain_id == chain_id)
            .filter(|e| e.asset.as_deref() == sym)
            .filter(|e| e.status != Status::Reverted)
            .filter(|e| e.timestamp + WEEK_SECS > now)
            .fold(U256::ZERO, |sum, e| sum.saturating_add(e.wei))
    }

    /// The rules the CLI enforces on input, checked again on load: a hand-edited store must not
    /// put a name on the approval screen, or an account into `cast`, that the CLI would refuse,
    /// nor give one name two addresses. It can't detect a valid-looking edit (INADEQUACIES #1).
    pub fn validate(&self) -> Result<()> {
        let mut names = std::collections::HashSet::new();
        let mut addresses = std::collections::HashSet::new();
        for p in &self.payers {
            if input::name(&p.name)? != p.name {
                bail!("wallet name {:?} isn't in normal form", p.name);
            }
            // A Ledger wallet has no keystore (D227); every other wallet names one, and a
            // Ledger wallet must not also name one.
            match &p.ledger {
                Some(path) => {
                    if !p.account.is_empty() {
                        bail!("wallet {:?} is a Ledger wallet and has no keystore", p.name);
                    }
                    crate::daemon::ledger::path_bytes(path)
                        .with_context(|| format!("wallet {:?}'s Ledger path", p.name))?;
                }
                None => {
                    input::account(&p.account)?;
                }
            }
            if !names.insert(&p.name) || !addresses.insert(p.address) {
                bail!("wallet \"{}\" ({}) is saved twice", p.name, p.address);
            }
        }
        names.clear();
        addresses.clear();
        for p in &self.payees {
            if input::name(&p.name)? != p.name {
                bail!("payee name {:?} isn't in normal form", p.name);
            }
            if !names.insert(&p.name) || !addresses.insert(p.address) {
                bail!("payee \"{}\" ({}) is saved twice", p.name, p.address);
            }
        }
        for p in &self.retired {
            if input::name(&p.name)? != p.name {
                bail!("retired payee name {:?} isn't in normal form", p.name);
            }
        }
        let mut rpcs = std::collections::HashSet::new();
        for r in &self.rpcs {
            let pin = crate::cast::pin(&r.network)?;
            if pin.name != r.network || input::name(&r.name)? != r.name {
                bail!(
                    "RPC provider {:?} on {:?} isn't in normal form",
                    r.name,
                    r.network
                );
            }
            crate::cast::rpc_url(&r.url)
                .with_context(|| format!("RPC provider \"{}\" on {}", r.name, r.network))?;
            if pin.presets.iter().any(|(n, _)| *n == r.name) || !rpcs.insert((&r.network, &r.name))
            {
                bail!(
                    "RPC provider \"{}\" on {} is saved twice",
                    r.name,
                    r.network
                );
            }
        }
        if let Some(a) = &self.active {
            for net in std::iter::once(&a.network).chain(a.rpc.keys()) {
                if crate::cast::pin(net)?.name != net {
                    bail!("network {net:?} isn't in normal form");
                }
            }
        }
        Ok(())
    }

    /// Adds a payee, refusing duplicate names or addresses (one name <-> one address).
    pub fn add_payee(&mut self, payee: Payee) -> Result<()> {
        if let Some(p) = self.payee_by_name(&payee.name) {
            bail!("\"{}\" is already saved as {}", p.name, p.address);
        }
        if let Some(p) = self.payee_by_address(payee.address) {
            bail!("{} is already saved as \"{}\"", p.address, p.name);
        }
        if let Some(p) = payee.ens.as_deref().and_then(|e| self.payee_by_ens(e)) {
            bail!(
                "{} is already saved as \"{}\"",
                payee.ens.as_deref().unwrap_or_default(),
                p.name
            );
        }
        self.payee_added.insert(key(payee.address), now());
        self.payees.push(payee);
        Ok(())
    }
}

pub struct Store {
    path: PathBuf,
    _lock: File,
    pub data: Data,
    /// Hash recorded on ledger entries reserved by this run (`LedgerEntry::request`).
    pub request: Option<String>,
}

/// Names and addresses only, the shape the pipeline reads (`query directory`).
/// No caps, ledger, never-ask list or password hash.
pub fn names(data: &Data) -> serde_json::Value {
    let list = |v: Vec<(&String, &Address)>| -> Vec<serde_json::Value> {
        v.into_iter()
            .map(|(n, a)| serde_json::json!({"name": n, "address": a}))
            .collect()
    };
    serde_json::json!({
        "payers": list(data.payers.iter().map(|p| (&p.name, &p.address)).collect()),
        "payees": list(data.payees.iter().map(|p| (&p.name, &p.address)).collect()),
    })
}

fn default_pipeline_reads() -> bool {
    true
}

/// Reads and validates the store without locking it, for read-only commands (`query`), which
/// must keep working while a payment holds the lock. `save` renames, so this sees a whole file.
pub fn load(path: &Path) -> Result<Data> {
    let data: Data = match fs::read_to_string(path) {
        Ok(text) => {
            serde_json::from_str(&text).with_context(|| format!("{} is corrupt", path.display()))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Data {
            pipeline_reads: true,
            tor_off: true,
            ..Data::default()
        },
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    data.validate()
        .with_context(|| format!("{} was edited outside policy-engine", path.display()))?;
    Ok(data)
}

impl Store {
    /// Loads the store and holds an exclusive lock on it until dropped.
    pub fn open(path: &Path) -> Result<Store> {
        if let Some(dir) = path.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("creating {}", dir.display()))?;
        }
        // Lock a sibling file: save() replaces store.json by rename, which would orphan a lock on it.
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path.with_extension("lock"))?;
        lock.try_lock()
            .map_err(|_| anyhow!("another policy-engine run is using {}", path.display()))?;
        let data = load(path)?;
        Ok(Store {
            path: path.to_path_buf(),
            _lock: lock,
            data,
            request: None,
        })
    }

    /// Atomic: write a 0600 temp file, fsync, rename over store.json.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn save(&self) -> Result<()> {
        let tmp = self.path.with_extension("tmp");
        let mut f = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(serde_json::to_string_pretty(&self.data)?.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, &self.path).with_context(|| format!("saving {}", self.path.display()))
    }

    /// Records a pending ledger entry before broadcast; returns its id.
    pub fn reserve(&mut self, tx: &ResolvedTx, chain_id: u64) -> Result<u64> {
        let id = self.data.ledger.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        self.data.ledger.push(LedgerEntry {
            id,
            chain_id,
            payee: tx.payee_address,
            wei: tx.amount_wei,
            timestamp: now(),
            status: Status::Pending,
            tx_hash: None,
            overridden: tx.overridden(),
            request: self.request.clone(),
            history_id: None,
            asset: (!tx.asset.is_eth()).then(|| tx.asset.symbol().to_string()),
            payer: Some(tx.payer_address),
        });
        self.save()?;
        Ok(id)
    }

    fn entry_mut(&mut self, entry: u64) -> Result<&mut LedgerEntry> {
        self.data
            .ledger
            .iter_mut()
            .find(|e| e.id == entry)
            .ok_or_else(|| anyhow!("ledger entry {entry} not found"))
    }

    /// Ties a reserved entry to its history row.
    pub fn link(&mut self, entry: u64, history_id: &str) -> Result<()> {
        self.entry_mut(entry)?.history_id = Some(history_id.into());
        self.save()
    }

    /// The hash of a broadcast payment, saved before waiting for its receipt so a reconcile
    /// can settle it later.
    pub fn record_hash(&mut self, entry: u64, hash: &str) -> Result<()> {
        self.entry_mut(entry)?.tx_hash = Some(hash.into());
        self.save()
    }

    /// Marks a reserved entry sent or reverted.
    pub fn settle(&mut self, entry: u64, receipt: &Receipt) -> Result<()> {
        let e = self.entry_mut(entry)?;
        e.status = if receipt.success {
            Status::Sent
        } else {
            Status::Reverted
        };
        e.tx_hash = Some(receipt.tx_hash.clone());
        self.save()
    }

    /// Adds a collected recurring cycle, already settled and dated at its due time so a late
    /// collect counts in the week it was due. Does nothing (returns false) when an entry for
    /// `history_id` exists, so reading the same log again is harmless. The caller saves.
    #[allow(clippy::too_many_arguments)]
    pub fn add_cycle(
        &mut self,
        chain_id: u64,
        (payer, payee): (Option<Address>, Address),
        wei: U256,
        due_at: u64,
        tx_hash: &str,
        (overridden, request): (bool, Option<String>),
        history_id: &str,
    ) -> bool {
        if self
            .data
            .ledger
            .iter()
            .any(|e| e.history_id.as_deref() == Some(history_id))
        {
            return false;
        }
        let id = self.data.ledger.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        self.data.ledger.push(LedgerEntry {
            id,
            chain_id,
            payee,
            wei,
            timestamp: due_at,
            status: Status::Sent,
            tx_hash: Some(tx_hash.into()),
            overridden,
            request,
            history_id: Some(history_id.into()),
            asset: None,
            payer,
        });
        true
    }

    /// Settles a reserved entry the node refused, so it stops counting toward the cap. Only
    /// for a transaction the node is known not to hold; an unknown outcome stays pending.
    pub fn settle_not_paid(&mut self, entry: u64) -> Result<()> {
        self.settle(
            entry,
            &Receipt {
                tx_hash: "marked-not-paid".into(),
                block: 0,
                gas_used: 0,
                gas_price_wei: None,
                success: false,
                raw: None,
            },
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {

    // regression: D205
    #[test]
    fn a_wallets_week_counts_its_own_payments_and_those_from_before_d205() {
        let (savings, daily, alice) = (
            Address::repeat_byte(1),
            Address::repeat_byte(2),
            Address::repeat_byte(9),
        );
        let mut d = Data::default();
        let e = |id, payer, wei: u64, age: u64| LedgerEntry {
            id,
            chain_id: 1,
            payee: alice,
            wei: U256::from(wei),
            timestamp: 1_000_000 - age,
            status: Status::Sent,
            tx_hash: None,
            overridden: false,
            request: None,
            history_id: None,
            asset: None,
            payer,
        };
        d.ledger = vec![
            e(1, Some(savings), 5, 10),
            e(2, Some(daily), 7, 10),
            e(3, None, 1, 10),                   // before D205: counts for both
            e(4, Some(savings), 100, WEEK_SECS), // a week old: not this week
        ];
        let eth = crate::types::Asset::Eth;
        assert_eq!(
            d.wallet_week_total(savings, 1, eth, 1_000_000),
            U256::from(6u64)
        );
        assert_eq!(
            d.wallet_week_total(daily, 1, eth, 1_000_000),
            U256::from(8u64)
        );
        assert_eq!(
            d.wallet_week_total(savings, 2, eth, 1_000_000),
            U256::ZERO,
            "another chain"
        );
        assert!(d.wallet_caps_of(savings).is_empty());
    }
    use super::*;

    /// D140: a removed payee is kept as retired; its name can be saved again for another
    /// address, a name lookup finds only the active one, and a store from before loads.
    #[test]
    fn retired_payees_are_kept_and_names_can_be_reused() {
        let mut d: Data = serde_json::from_str(
            r#"{"payees": [{"name": "vinay",
            "address": "0x0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a"}]}"#,
        )
        .unwrap();
        assert!(d.retired.is_empty() && d.payees[0].retiring.is_none());
        let old = d.payees[0].address;
        let r = d.retire("vinay", 1_700_000_000).unwrap();
        assert_eq!((r.address, r.retired_at), (old, 1_700_000_000));
        assert!(d.payee_by_name("vinay").is_none());
        assert!(d.retire("vinay", 1).is_none(), "nothing left to retire");
        let new = Address::repeat_byte(0xb);
        d.add_payee(Payee {
            name: "vinay".into(),
            address: new,
            tx_cap_wei: None,
            weekly_cap_wei: None,
            ens: None,
            retiring: None,
            token_caps: Default::default(),
        })
        .unwrap();
        assert_eq!(d.payee_by_name("vinay").unwrap().address, new);
        assert_eq!(d.retired_by_address(old).unwrap().name, "vinay");
        assert_eq!(d.retired_by_name("vinay").unwrap().address, old);
        assert!(d.retired_by_address(new).is_none());
        d.validate().unwrap();
        // It round-trips, and an empty list isn't written.
        let back: Data = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(back, d);
        assert!(
            !serde_json::to_string(&Data::default())
                .unwrap()
                .contains("retired")
        );
    }

    pub fn temp_store_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pe-test-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir.join("store.json")
    }

    fn entry(id: u64, payee: Address, eth: u64, age: u64, status: Status) -> LedgerEntry {
        LedgerEntry {
            payer: None,
            id,
            chain_id: 1,
            payee,
            wei: U256::from(eth),
            timestamp: 1_000_000 - age,
            status,
            tx_hash: None,
            overridden: false,
            request: None,
            history_id: None,
            asset: None,
        }
    }

    #[test]
    fn week_total_rolls_and_counts_pending() {
        let a = Address::repeat_byte(1);
        let d = Data {
            ledger: vec![
                entry(1, a, 1, 0, Status::Sent),
                entry(2, a, 2, WEEK_SECS - 1, Status::Pending), // still inside the window
                entry(3, a, 4, WEEK_SECS, Status::Sent),        // exactly 7 days old: out
                entry(4, a, 8, 10, Status::Reverted),           // reverted: never counts
                entry(5, Address::repeat_byte(2), 16, 0, Status::Sent), // other payee
            ],
            ..Default::default()
        };
        assert_eq!(d.week_total(a, 1, 1_000_000), U256::from(3u64));
        assert_eq!(d.week_total(a, 2, 1_000_000), U256::ZERO); // other chain
    }

    // regression: policy engine D210
    #[test]
    fn new_and_legacy_stores_default_to_reads_and_preserve_explicit_opt_out() {
        let fresh = load(&temp_store_path("fresh-privacy")).unwrap();
        assert!(fresh.reads_open() && fresh.tor_off);
        let legacy: Data = serde_json::from_str("{}").unwrap();
        assert!(legacy.reads_open() && !legacy.tor_off);
        let mut disabled = fresh;
        disabled.pipeline_reads = false;
        let stored: Data =
            serde_json::from_str(&serde_json::to_string(&disabled).unwrap()).unwrap();
        assert!(!stored.reads_open());
    }

    #[test]
    fn access_mode_defaults_to_dev() {
        let parse = |s| serde_json::from_str::<Data>(s);
        assert_eq!(parse("{}").unwrap().access_mode, AccessMode::Dev);
        let d = parse(r#"{"accessMode":"setgid"}"#).unwrap();
        assert_eq!(d.access_mode, AccessMode::Setgid);
        assert!(parse(r#"{"accessMode":"root"}"#).is_err());
        assert_eq!(
            serde_json::to_string(&Data::default())
                .unwrap()
                .find("access"),
            None
        );
    }

    #[test]
    fn one_name_one_address() {
        let mut d = Data::default();
        let p = |n: &str, b| Payee {
            name: n.into(),
            address: Address::repeat_byte(b),
            tx_cap_wei: None,
            weekly_cap_wei: None,
            ens: None,
            token_caps: Default::default(),
            retiring: None,
        };
        d.add_payee(p("alice", 1)).unwrap();
        assert!(d.add_payee(p("alice", 2)).is_err());
        assert!(d.add_payee(p("bob", 1)).is_err());
        // One ENS name, one payee: it is how a payment finds it (D106).
        let mut carol = p("carol", 3);
        carol.ens = Some("carol.eth".into());
        d.add_payee(carol.clone()).unwrap();
        assert_eq!(
            d.payee_by_ens("carol.eth").map(|p| p.name.as_str()),
            Some("carol")
        );
        let mut again = p("carol2", 4);
        again.ens = carol.ens;
        assert!(d.add_payee(again).is_err());
    }

    #[test]
    fn hand_edited_names_are_refused_on_load() {
        let path = temp_store_path("validate");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let a = "0x0000000000000000000000000000000000000001";
        let b = "0x0000000000000000000000000000000000000002";
        for (payees, ok) in [
            (format!(r#"[{{"name":"alice","address":"{a}"}}]"#), true),
            (
                format!(r#"[{{"name":"Alice\u001b[2J","address":"{a}"}}]"#),
                false,
            ),
            (
                format!(
                    r#"[{{"name":"alice","address":"{a}"}},{{"name":"alice","address":"{b}"}}]"#
                ),
                false,
            ),
        ] {
            fs::write(&path, format!(r#"{{"payees":{payees}}}"#)).unwrap();
            assert_eq!(Store::open(&path).is_ok(), ok, "{payees}");
        }
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn save_roundtrip_lock_and_perms() {
        use std::os::unix::fs::PermissionsExt;
        let path = temp_store_path("store");
        let mut s = Store::open(&path).unwrap();
        assert!(
            Store::open(&path).is_err(),
            "second open must fail while locked"
        );
        s.data.never_ask.push("carol".into());
        s.save().unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        drop(s);
        assert_eq!(Store::open(&path).unwrap().data.never_ask, vec!["carol"]);
    }

    #[test]
    fn reserve_records_request_and_names_are_names_only() {
        let path = temp_store_path("export");
        let mut s = Store::open(&path).unwrap();
        s.request = Some("ab".repeat(32));
        s.data.password_hash = Some("secret-hash".into());
        s.data
            .add_payee(Payee {
                name: "alice".into(),
                address: Address::repeat_byte(0xa),
                tx_cap_wei: Some(U256::from(1u64)),
                weekly_cap_wei: None,
                ens: None,
                token_caps: Default::default(),
                retiring: None,
            })
            .unwrap();
        let id = s
            .reserve(&crate::policy::tests::tx(1, 0, None, None), 1)
            .unwrap();
        assert_eq!(s.data.ledger[0].id, id);
        assert_eq!(s.data.ledger[0].request.as_deref(), Some(&*"ab".repeat(32)));

        let v = names(&s.data);
        assert_eq!(
            v,
            serde_json::json!({"payers": [], "payees": [
                {"name": "alice", "address": Address::repeat_byte(0xa)}
            ]})
        );
        let text = v.to_string();
        assert!(!text.contains("secret") && !text.contains("ledger"));
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_refused_payment_stops_counting() {
        let path = temp_store_path("not-paid");
        let mut s = Store::open(&path).unwrap();
        let tx = crate::policy::tests::tx(1, 0, None, None);
        let id = s.reserve(&tx, 1).unwrap();
        assert_eq!(s.data.week_total(tx.payee_address, 1, now()), tx.amount_wei);
        s.settle_not_paid(id).unwrap();
        assert_eq!(s.data.ledger[0].status, Status::Reverted);
        assert_eq!(s.data.week_total(tx.payee_address, 1, now()), U256::ZERO);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_late_collect_counts_in_its_due_week() {
        let path = temp_store_path("late-cycle");
        let mut store = Store::open(&path).unwrap();
        let alice = Address::repeat_byte(0xa);
        let day = 86_400;
        let now = 100 * day;
        // Three weekly cycles collected together today: only the one due inside the last
        // seven days counts this week.
        for (n, due) in [(0u64, 79 * day), (1, 86 * day), (2, 93 * day + 1)] {
            let id = format!("cycle-{n}");
            assert!(store.add_cycle(
                31337,
                (None, alice),
                U256::from(5u64),
                due,
                "0xc",
                (false, None),
                &id
            ));
            assert!(!store.add_cycle(
                31337,
                (None, alice),
                U256::from(5u64),
                due,
                "0xc",
                (false, None),
                &id
            ));
        }
        assert_eq!(store.data.ledger.len(), 3);
        assert_eq!(store.data.week_total(alice, 31337, now), U256::from(5u64));
        // A day later all three are out of the window, though they were collected today.
        assert_eq!(store.data.week_total(alice, 31337, 101 * day), U256::ZERO);
        store.save().unwrap();
        drop(store);
        assert_eq!(Store::open(&path).unwrap().data.ledger.len(), 3);
    }
}
