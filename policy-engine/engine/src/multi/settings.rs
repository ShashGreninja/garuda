//! f020203. `settings.json`, beside `store.json`: the user's saved batching mode (A, B, B.1,
//! B.2) and, per wallet, the batching method (BatchPayer contract or EIP-7702).
//!
//! Read and written only while `Store::open` holds the store's lock. Same protections as the
//! store (0600, atomic rename) and the same limit (INADEQUACIES #1): anything running as the
//! user can edit it. Changing a saved value goes through the policy password (D47).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// What fails together when one payment of a multi-payee run fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// A: no batching. One transaction per payment; each succeeds or fails on its own.
    Separate,
    /// B: everything in one batch transaction; any failure reverts all of it.
    #[default]
    AllOrNothing,
    /// B.1: batched in chunks; a failure reverts only its own chunk.
    PerChunk,
    /// B.2: batched in chunks; a failed payment is skipped and refunded, the rest go through.
    PerPayment,
}

impl Mode {
    pub const ALL: [Mode; 4] = [
        Mode::Separate,
        Mode::AllOrNothing,
        Mode::PerChunk,
        Mode::PerPayment,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Mode::Separate => "A",
            Mode::AllOrNothing => "B",
            Mode::PerChunk => "B.1",
            Mode::PerPayment => "B.2",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Separate => "A: no batching, one transaction per payment",
            Mode::AllOrNothing => "B: all batched, all or nothing",
            Mode::PerChunk => "B.1: batched in chunks, all or nothing per chunk",
            Mode::PerPayment => "B.2: batched in chunks, each payment on its own",
        }
    }

    /// One worked example, so the choice is about outcomes, not mechanics.
    pub fn example(self) -> &'static str {
        match self {
            Mode::Separate => {
                "If bob's payment fails, alice and carol are still paid. Costs the most gas from 3 payees up."
            }
            Mode::AllOrNothing => {
                "If bob's payment fails, nobody is paid and nothing leaves your wallet but gas."
            }
            Mode::PerChunk => {
                "If bob's payment fails, everyone in bob's chunk is unpaid; other chunks are still paid."
            }
            Mode::PerPayment => {
                "If bob's payment fails, only bob is unpaid; his ETH is refunded in the same transaction."
            }
        }
    }

    pub fn batches(self) -> bool {
        self != Mode::Separate
    }
}

/// How a wallet batches. Mirrors `batch::state::SetupKind`, kept separate so a saved
/// preference and what is actually set up on chain can't be confused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Method {
    Contract,
    Delegated,
}

impl Method {
    pub fn label(self) -> &'static str {
        match self {
            Method::Contract => "BatchPayer contract (your wallet stays an ordinary account)",
            Method::Delegated => "EIP-7702 delegated wallet (cheaper; code runs in your wallet)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PayerMethod {
    pub payer: String,
    pub method: Method,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    /// None until the user first saves one; the default (B) applies meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<PayerMethod>,
    /// Per wallet, whether the user allowed EIP-7702 on it (D95): absent until first asked.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub eip7702: Vec<PayerOptIn>,
    /// The most a swap may lose to price movement, in basis points (D101). None: 50.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slippage_bps: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PayerOptIn {
    pub payer: String,
    pub on: bool,
}

/// D101: a swap's default slippage (0.5%), and the most it can ever be set to (10%).
pub const DEFAULT_SLIPPAGE_BPS: u32 = 50;
pub const MAX_SLIPPAGE_BPS: u32 = 1_000;

pub fn path_for(store_path: &Path) -> PathBuf {
    store_path.with_file_name("settings.json")
}

impl Settings {
    pub fn load(path: &Path) -> Result<Settings> {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("{} is corrupt", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Atomic: 0600 temp file, fsync, rename. Call only while the store lock is held.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp-settings");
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

    pub fn mode(&self) -> Mode {
        self.mode.unwrap_or_default()
    }

    pub fn slippage_bps(&self) -> u32 {
        self.slippage_bps.unwrap_or(DEFAULT_SLIPPAGE_BPS)
    }

    pub fn method(&self, payer: &str) -> Option<Method> {
        self.methods
            .iter()
            .find(|m| m.payer == payer)
            .map(|m| m.method)
    }

    pub fn set_method(&mut self, payer: &str, method: Method) {
        self.methods.retain(|m| m.payer != payer);
        self.methods.push(PayerMethod {
            payer: payer.to_string(),
            method,
        });
    }

    /// `None`: never asked. `Some(false)`: the user said no (D95).
    pub fn eip7702(&self, payer: &str) -> Option<bool> {
        self.eip7702.iter().find(|o| o.payer == payer).map(|o| o.on)
    }

    pub fn set_eip7702(&mut self, payer: &str, on: bool) {
        self.eip7702.retain(|o| o.payer != payer);
        self.eip7702.push(PayerOptIn {
            payer: payer.to_string(),
            on,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_all_or_nothing_and_round_trips() {
        let s = Settings::default();
        assert_eq!(s.mode(), Mode::AllOrNothing);
        assert_eq!(serde_json::to_string(&s).unwrap(), "{}");
        let mut s = s;
        s.mode = Some(Mode::PerPayment);
        s.set_method("savings", Method::Contract);
        s.set_method("savings", Method::Delegated);
        let text = serde_json::to_string(&s).unwrap();
        assert_eq!(
            text,
            r#"{"mode":"perPayment","methods":[{"payer":"savings","method":"delegated"}]}"#
        );
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), s);
        assert!(serde_json::from_str::<Settings>(r#"{"mode":"perPayment","x":1}"#).is_err());
    }

    #[test]
    fn save_is_private_and_atomic() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pe-settings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = path_for(&dir.join("store.json"));
        let s = Settings {
            mode: Some(Mode::Separate),
            methods: vec![],
            eip7702: vec![],
            slippage_bps: None,
        };
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }
}
