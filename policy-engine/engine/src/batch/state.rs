//! f020202. `batch.json`, beside `store.json`: which batching setup each payer chose on each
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
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::mandate::{Mandate, fmt_day};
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

    fn find(&self, chain_id: u64, payer: &str, id: &str) -> Option<&Progress> {
        self.progress
            .iter()
            .find(|p| p.chain_id == chain_id && p.payer == payer && p.mandate == id)
    }

    fn find_mut(&mut self, chain_id: u64, payer: &str, id: &str) -> Option<&mut Progress> {
        self.progress
            .iter_mut()
            .find(|p| p.chain_id == chain_id && p.payer == payer && p.mandate == id)
    }

    /// Cycles already paid. Errors if the mandate changed under the same id, if it was
    /// shortened below what was paid, or if a cycle's outcome is still unknown.
    pub fn paid(&self, chain_id: u64, payer: &str, m: &Mandate) -> Result<u32> {
        let Some(p) = self.find(chain_id, payer, &m.id) else {
            return Ok(0);
        };
        if p.fingerprint != m.fingerprint() {
            bail!(
                "mandate {:?} changed (payee, amount, start or interval) after {} cycle(s) were paid. Give the new schedule a new id.",
                m.id,
                p.paid
            );
        }
        if p.paid > m.cycles {
            bail!(
                "mandate {:?} lists {} cycles but {} are already paid",
                m.id,
                m.cycles,
                p.paid
            );
        }
        if !p.pending.is_empty() {
            let hashes: Vec<&str> = p
                .pending
                .iter()
                .map(|c| c.tx_hash.as_deref().unwrap_or("no hash"))
                .collect();
            bail!(
                "mandate {:?} has a payment whose outcome is unknown ({}). Check it, then run `policy-engine batch clear-pending {}`.",
                m.id,
                hashes.join(", "),
                m.id
            );
        }
        Ok(p.paid)
    }

    /// I19 (D43): a mandate from a `recurring` request must not start before the day of its
    /// first `batch run`. Once `batch.json` has any record of it (paid, skipped, paused or
    /// pending), missed cycles are OVERDUE as usual.
    pub fn check_first_start(
        &self,
        chain_id: u64,
        payer: &str,
        m: &Mandate,
        today: i64,
    ) -> Result<()> {
        if m.start < today && self.find(chain_id, payer, &m.id).is_none() {
            bail!(
                "mandate {:?} starts on {}, before today ({}), and nothing of it has run yet. A recurring request can't start in the past: ask for a new one that starts today or later.",
                m.id,
                fmt_day(m.start),
                fmt_day(today)
            );
        }
        Ok(())
    }

    fn entry(&mut self, chain_id: u64, payer: &str, m: &Mandate) -> &mut Progress {
        if self.find(chain_id, payer, &m.id).is_none() {
            self.progress.push(Progress {
                chain_id,
                payer: payer.to_string(),
                mandate: m.id.clone(),
                fingerprint: m.fingerprint(),
                paid: 0,
                skipped: vec![],
                paused: false,
                pending: vec![],
            });
        }
        self.find_mut(chain_id, payer, &m.id)
            .expect("just inserted")
    }

    /// Records `cycle` as skipped: done, but never paid. Same ordering rule as `mark_paid`.
    pub fn mark_skipped(
        &mut self,
        chain_id: u64,
        payer: &str,
        m: &Mandate,
        cycle: u32,
    ) -> Result<()> {
        self.mark_paid(chain_id, payer, m, cycle)?;
        let e = self.entry(chain_id, payer, m);
        e.skipped.push(cycle);
        Ok(())
    }

    pub fn is_paused(&self, chain_id: u64, payer: &str, id: &str) -> bool {
        self.find(chain_id, payer, id).is_some_and(|p| p.paused)
    }

    pub fn set_paused(&mut self, chain_id: u64, payer: &str, m: &Mandate, paused: bool) {
        self.entry(chain_id, payer, m).paused = paused;
    }

    /// Records `cycle` as paid. Cycles are paid in order, so this must be the next one.
    pub fn mark_paid(&mut self, chain_id: u64, payer: &str, m: &Mandate, cycle: u32) -> Result<()> {
        let e = self.entry(chain_id, payer, m);
        if cycle != e.paid {
            bail!(
                "mandate {:?}: cycle {} paid out of order (next is {})",
                m.id,
                cycle + 1,
                e.paid + 1
            );
        }
        e.paid += 1;
        e.pending.retain(|c| c.cycle != cycle);
        Ok(())
    }

    pub fn mark_pending(
        &mut self,
        chain_id: u64,
        payer: &str,
        m: &Mandate,
        cycle: u32,
        tx_hash: Option<String>,
    ) {
        let e = self.entry(chain_id, payer, m);
        e.pending.retain(|c| c.cycle != cycle);
        e.pending.push(PendingCycle { cycle, tx_hash });
    }

    /// For `clear-pending`: every pending cycle of a mandate id.
    pub fn pending(&self, chain_id: u64, payer: &str, id: &str) -> Vec<PendingCycle> {
        self.find(chain_id, payer, id)
            .map(|p| p.pending.clone())
            .unwrap_or_default()
    }

    /// Resolves a pending cycle: `paid` true moves it to paid (it must be next in order).
    pub fn settle_pending(
        &mut self,
        chain_id: u64,
        payer: &str,
        id: &str,
        cycle: u32,
        paid: bool,
    ) -> Result<()> {
        let e = self
            .find_mut(chain_id, payer, id)
            .ok_or_else(|| anyhow::anyhow!("no progress recorded for mandate {id:?}"))?;
        if !e.pending.iter().any(|c| c.cycle == cycle) {
            bail!("cycle {} of {id:?} is not pending", cycle + 1);
        }
        if paid {
            if cycle != e.paid {
                bail!("cycle {} of {id:?} is not the next one to pay", cycle + 1);
            }
            e.paid += 1;
        }
        e.pending.retain(|c| c.cycle != cycle);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::mandate::parse;
    use super::*;

    fn mandate(start: &str) -> Mandate {
        parse(&format!(
            // The payee is named "rent", so the derived mandate id is "rent".
            r#"{{"intent":"recurring","requested_at":1,"payer":"savings","payees":["rent"],"amounts":["0.1"],"starts":["{start}"],"every":["month"],"counts":[3],"caps":["0.1"]}}"#
        ))
        .unwrap()
        .mandates
        .remove(0)
    }

    #[test]
    fn progress_is_ordered_and_tied_to_the_schedule() {
        let m = mandate("2026-12-01");
        let mut s = State::default();
        assert_eq!(s.paid(1, "savings", &m).unwrap(), 0);
        assert!(s.mark_paid(1, "savings", &m, 1).is_err(), "out of order");
        s.mark_paid(1, "savings", &m, 0).unwrap();
        assert_eq!(s.paid(1, "savings", &m).unwrap(), 1);
        assert_eq!(s.paid(2, "savings", &m).unwrap(), 0, "per chain");
        let moved = mandate("2026-12-02");
        assert!(
            s.paid(1, "savings", &moved).is_err(),
            "same id, new schedule"
        );
        let mut shorter = m.clone();
        shorter.cycles = 0;
        assert!(s.paid(1, "savings", &shorter).is_err());
    }

    #[test]
    fn a_past_start_is_refused_only_before_the_first_run() {
        let m = mandate("2026-12-01");
        let start = m.start;
        let mut s = State::default();
        s.check_first_start(1, "savings", &m, start).unwrap();
        s.check_first_start(1, "savings", &m, start - 1).unwrap();
        assert!(s.check_first_start(1, "savings", &m, start + 1).is_err());
        s.mark_paid(1, "savings", &m, 0).unwrap();
        s.check_first_start(1, "savings", &m, start + 40).unwrap();
        assert!(
            s.check_first_start(2, "savings", &m, start + 1).is_err(),
            "per chain"
        );
    }

    #[test]
    fn skipped_cycles_count_as_done_and_pause_is_per_chain() {
        let m = mandate("2026-12-01");
        let mut s = State::default();
        s.mark_skipped(1, "savings", &m, 0).unwrap();
        s.mark_paid(1, "savings", &m, 1).unwrap();
        assert!(s.mark_skipped(1, "savings", &m, 0).is_err(), "out of order");
        assert_eq!(s.paid(1, "savings", &m).unwrap(), 2);
        assert_eq!(s.progress[0].skipped, vec![0]);
        assert!(!s.is_paused(1, "savings", "rent"));
        s.set_paused(1, "savings", &m, true);
        assert!(s.is_paused(1, "savings", "rent"));
        assert!(!s.is_paused(2, "savings", "rent"));
        // Older batch.json files (no skipped/paused fields) still load.
        let old = r#"{"progress":[{"chainId":1,"payer":"savings","mandate":"rent","fingerprint":"x","paid":1}]}"#;
        let st: State = serde_json::from_str(old).unwrap();
        assert!(!st.progress[0].paused && st.progress[0].skipped.is_empty());
    }

    #[test]
    fn unknown_outcomes_block_until_cleared() {
        let m = mandate("2026-12-01");
        let mut s = State::default();
        s.mark_pending(1, "savings", &m, 0, Some("0xabc".into()));
        let err = s.paid(1, "savings", &m).unwrap_err().to_string();
        assert!(err.contains("0xabc"), "{err}");
        assert!(s.settle_pending(1, "savings", "rent", 1, true).is_err());
        s.settle_pending(1, "savings", "rent", 0, true).unwrap();
        assert_eq!(s.paid(1, "savings", &m).unwrap(), 1);

        s.mark_pending(1, "savings", &m, 1, None);
        s.settle_pending(1, "savings", "rent", 1, false).unwrap();
        assert_eq!(
            s.paid(1, "savings", &m).unwrap(),
            1,
            "not paid: retried next run"
        );
    }

    #[test]
    fn save_round_trip_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("pe-batch-state-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = path_for(&dir.join("store.json"));
        let mut s = State::default();
        s.mark_paid(1, "savings", &mandate("2026-12-01"), 0)
            .unwrap();
        s.save(&path).unwrap();
        assert_eq!(State::load(&path).unwrap(), s);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let _ = fs::remove_dir_all(&dir);
    }
}
