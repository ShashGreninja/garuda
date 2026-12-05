//! development. `batch.json`, beside `store.json`: which batching setup each payer chose on each
//! chain, measured gas profiles, and how many cycles of each mandate are paid.
//!
//! It is only read and written while `Store::open` holds the store's lock, so two runs can
//! never pay the same cycle twice. Same protections as the store: 0600, atomic rename.
//! Same limit too (INADEQUACIES #1): anything running as the user can edit it.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use alloy_primitives::{Address, B256};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::plan::Mode;
use super::profile::GasProfile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SetupKind {
    BatchPayer,
    Delegated,
}

impl From<SetupKind> for Mode {
    fn from(k: SetupKind) -> Mode {
        match k {
            SetupKind::BatchPayer => Mode::BatchPayer,
            SetupKind::Delegated => Mode::Delegated,
        }
    }
}

impl From<Mode> for SetupKind {
    fn from(m: Mode) -> SetupKind {
        match m {
            Mode::BatchPayer => SetupKind::BatchPayer,
            Mode::Delegated => SetupKind::Delegated,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Setup {
    pub chain_id: u64,
    pub payer: Address,
    pub kind: SetupKind,
    /// The BatchPayer contract, or the BatchExecutor the account delegates to.
    pub contract: Address,
    /// keccak256 of the contract's runtime code when set up; checked before every batch.
    pub code_hash: B256,
    pub tx_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Progress {
    pub chain_id: u64,
    pub payer: String,
    pub mandate: String,
    /// `Mandate::fingerprint` when the first cycle was paid.
    pub fingerprint: String,
    /// Cycles 0..paid are done: paid, or skipped on purpose (listed in `skipped`).
    pub paid: u32,
    /// Cycles the user chose not to pay (`--skip-missed`, or resuming after a pause). They
    /// count as done, so they are never paid later in a lump.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<u32>,
    /// Paused with `batch pause`: never planned or paid until `batch resume`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// Cycles sent whose outcome is unknown (cast failed after it may have broadcast).
    /// They block the mandate until `batch clear-pending` checks them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<PendingCycle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingCycle {
    pub cycle: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_hash: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct State {
    #[serde(default)]
    pub setups: Vec<Setup>,
    #[serde(default)]
    pub profiles: Vec<GasProfile>,
    #[serde(default)]
    pub progress: Vec<Progress>,
}

pub fn path_for(store_path: &Path) -> PathBuf {
    store_path.with_file_name("batch.json")
}

impl State {
    pub fn load(path: &Path) -> Result<State> {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("{} is corrupt", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(State::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Atomic: 0600 temp file, fsync, rename. Call only while the store lock is held.
    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("tmp-batch");
        let mut f = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(serde_json::to_string_pretty(self)?.as_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, path).with_context(|| format!("saving {}", path.display()))
    }

    pub fn setup(&self, chain_id: u64, payer: Address) -> Option<&Setup> {
        self.setups
            .iter()
            .find(|s| s.chain_id == chain_id && s.payer == payer)
    }

    pub fn set_setup(&mut self, setup: Setup) {
        self.setups
            .retain(|s| !(s.chain_id == setup.chain_id && s.payer == setup.payer));
        self.setups.push(setup);
    }

    pub fn profile(&self, chain_id: u64) -> Option<&GasProfile> {
        self.profiles.iter().find(|p| p.chain_id == chain_id)
    }

    pub fn set_profile(&mut self, profile: GasProfile) {
        self.profiles.retain(|p| p.chain_id != profile.chain_id);
        self.profiles.push(profile);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_round_trip_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pe-batch-state-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = path_for(&dir.join("store.json"));
        let s = State::default();
        s.save(&path).unwrap();
        assert_eq!(State::load(&path).unwrap(), s);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }
}
