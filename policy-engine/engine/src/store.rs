//! f010201. store.json: password hash, payers, payees, never-ask list, spend ledger.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::types::{Receipt, ResolvedTx};

pub fn default_path() -> Result<PathBuf> {
    todo!("f010201: $XDG_CONFIG_HOME/policy-engine/store.json")
}

pub struct Store {}

impl Store {
    /// Loads the store and holds an exclusive lock on it until dropped.
    pub fn open(_path: &Path) -> Result<Store> {
        todo!("f010201")
    }

    /// Records a pending ledger entry before broadcast; returns its id.
    pub fn reserve(&mut self, _tx: &ResolvedTx, _chain_id: u64) -> Result<u64> {
        todo!("f010201")
    }

    /// Marks a reserved entry sent or reverted.
    pub fn settle(&mut self, _entry: u64, _receipt: &Receipt) -> Result<()> {
        todo!("f010201")
    }
}
