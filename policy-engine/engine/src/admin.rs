//! f010201. `payer`, `payee` and `password` subcommands. Variants may change on f010201.

use std::path::Path;

use anyhow::Result;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum PayerCmd {
    /// Link a wallet name to an address and a Foundry keystore account
    Add {
        name: String,
        address: String,
        account: String,
    },
    List,
}

#[derive(Subcommand)]
pub enum PayeeCmd {
    Add {
        name: String,
        address: String,
        /// Per-transaction cap in ETH
        #[arg(long)]
        tx_cap: Option<String>,
        /// Rolling 7-day cap in ETH
        #[arg(long)]
        weekly_cap: Option<String>,
    },
    List,
}

#[derive(Subcommand)]
pub enum PasswordCmd {
    Set,
    Change,
}

pub fn payer(_cmd: PayerCmd, _store: &Path) -> Result<()> {
    todo!("f010201")
}

pub fn payee(_cmd: PayeeCmd, _store: &Path) -> Result<()> {
    todo!("f010201")
}

pub fn password(_cmd: PasswordCmd, _store: &Path) -> Result<()> {
    todo!("f010201")
}
