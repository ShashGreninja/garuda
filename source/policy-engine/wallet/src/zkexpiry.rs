//! The private zkAPI note's expiry. The vault gives each note an expiry (deposit + its TTL,
//! 30 days upstream, rounded up to a whole day); from then on anyone may call
//! `claimExpired`, which sends the whole deposit to the zkAPI treasury. So the wallet:
//!
//! - from 16 days before the expiry (day 14 of a 30-day note) reminds the user each time it
//!   starts;
//! - in the last 7 days, if the user approved an automatic withdrawal for that note (once,
//!   with the policy password, naming the destination), withdraws it the first time it
//!   starts; without that approval it warns in red each time it starts, until withdrawn.
//!
//! What the wallet keeps for the note (id, expiry, the approved destination) is a private
//! file next to the zkAPI mode file. An approval is for one note of one deployment only.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::zkapi::{profile_file_name, read_private_json, write_private_json};
use crate::zkapi_admin::{ANVIL, NoteExpiry, eth_gwei};

pub const DAY: u64 = 86_400;
/// Reminders start this long before the expiry: day 14 of a 30-day note.
pub const REMIND_BEFORE: u64 = 16 * DAY;
/// The last week: the automatic withdrawal runs, or the warning turns red.
pub const LAST_WEEK: u64 = 7 * DAY;
/// The automatic withdrawal pays at most this share of the note in network fee (percent);
/// a higher fee is left for the user to approve by hand.
pub const AUTO_FEE_PERCENT: u128 = 10;
/// Anvil test chain only: shift the wallet's clock by this many days, to test the
/// reminders without waiting weeks (the vault's expiry comes from the chain's clock).
const TEST_CLOCK_ENV: &str = "ZKAPI_TEST_CLOCK_OFFSET_DAYS";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Early,
    Remind,
    LastWeek,
    Expired,
}

pub fn stage(now: u64, expiry: u64) -> Stage {
    if now >= expiry {
        Stage::Expired
    } else if now + LAST_WEEK >= expiry {
        Stage::LastWeek
    } else if now + REMIND_BEFORE >= expiry {
        Stage::Remind
    } else {
        Stage::Early
    }
}

/// Whole days left, rounded up (the last hours still count as a day).
pub fn days_left(now: u64, expiry: u64) -> u64 {
    expiry.saturating_sub(now).div_ceil(DAY)
}

/// A unix time as a UTC date, `2026-12-31`.
pub fn date(ts: u64) -> String {
    // Howard Hinnant's civil_from_days.
    let z = (ts / DAY) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Now, in unix seconds. On the anvil test chain only, shifted by
/// `ZKAPI_TEST_CLOCK_OFFSET_DAYS`; every other network uses the real clock.
pub fn now_secs(chain_id: u64) -> u64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if chain_id != ANVIL {
        return now;
    }
    let days = std::env::var(TEST_CLOCK_ENV)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0);
    now + days.min(3_650) * DAY
}

/// What the wallet keeps about the active note.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub chain_id: u64,
    pub deployment_id: String,
    pub note_id: u64,
    pub expiry_ts: u64,
    /// The private balance when last seen (gwei).
    pub balance: u64,
    /// The destination the user approved for the automatic withdrawal, if any.
    pub auto: Option<String>,
}

fn file_name() -> String {
    profile_file_name("zkapi-expiry")
}

impl Record {
    fn to_json(&self) -> Value {
        json!({
            "version": 1,
            "chain_id": self.chain_id,
            "deployment_id": self.deployment_id,
            "note_id": self.note_id,
            "expiry_ts": self.expiry_ts,
            "balance": self.balance,
            "auto_destination": self.auto,
        })
    }

    fn from_json(v: &Value) -> Option<Record> {
        if v["version"] != 1 {
            return None;
        }
        let auto = match &v["auto_destination"] {
            Value::Null => None,
            d => {
                Some(String::from(d.as_str().filter(|d| {
                    crate::zkapi_admin::is_address(&Value::from(*d))
                })?))
            }
        };
        Some(Record {
            chain_id: v["chain_id"].as_u64()?,
            deployment_id: v["deployment_id"].as_str()?.to_string(),
            note_id: v["note_id"].as_u64()?,
            expiry_ts: v["expiry_ts"].as_u64().filter(|t| *t > 0)?,
            balance: v["balance"].as_u64()?,
            auto,
        })
    }

    pub fn load(dir: &Path) -> Result<Option<Record>, String> {
        let name = file_name();
        match read_private_json(dir, &name)? {
            None => Ok(None),
            Some(v) => Record::from_json(&v)
                .map(Some)
                .ok_or_else(|| format!("{name} is invalid")),
        }
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        write_private_json(dir, &file_name(), &self.to_json())
    }

    pub fn clear(dir: &Path) -> Result<(), String> {
        match std::fs::remove_file(dir.join(file_name())) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("could not remove {}: {e}", file_name()))
            }
            _ => Ok(()),
        }
    }

    pub fn stage(&self, now: u64) -> Stage {
        stage(now, self.expiry_ts)
    }

    /// The first day of the last week (when the automatic withdrawal runs).
    pub fn last_week_from(&self) -> u64 {
        self.expiry_ts.saturating_sub(LAST_WEEK)
    }
}

/// The record for what the client shows now: the same note keeps its approval; another
/// note (or another deployment) starts without one; no note, no record.
pub fn observe(
    saved: Option<&Record>,
    chain_id: u64,
    deployment_id: &str,
    note: Option<&NoteExpiry>,
) -> Option<Record> {
    let note = note?;
    let same = saved.filter(|r| {
        r.chain_id == chain_id && r.deployment_id == deployment_id && r.note_id == note.note_id
    });
    Some(Record {
        chain_id,
        deployment_id: deployment_id.to_string(),
        note_id: note.note_id,
        expiry_ts: note.expiry_ts,
        balance: note.balance,
        auto: same.and_then(|r| r.auto.clone()),
    })
}

/// What to tell the user when the wallet starts: `(red, text)`, or nothing yet. `running`:
/// the zkAPI client is up, so an approved automatic withdrawal can run now.
pub fn notice(r: &Record, now: u64, running: bool) -> Option<(bool, String)> {
    let what = format!(
        "your private zkAPI balance of {} ETH (note #{})",
        eth_gwei(r.balance),
        r.note_id
    );
    let (on, left) = (date(r.expiry_ts), days_left(now, r.expiry_ts));
    let days = |n: u64| {
        if n == 1 {
            "1 day".to_string()
        } else {
            format!("{n} days")
        }
    };
    match (r.stage(now), &r.auto) {
        (Stage::Early, _) => None,
        (Stage::Remind, Some(to)) => Some((
            false,
            format!(
                "zkAPI: {what} expires on {on} ({}). It will be withdrawn automatically to \
                 {to} when you open the wallet from {}.",
                days(left),
                date(r.last_week_from())
            ),
        )),
        (Stage::Remind, None) => Some((
            false,
            format!(
                "zkAPI: {what} expires on {on} ({}). Withdraw it before then (F7 → [W]) or \
                 set an automatic withdrawal (F7 → [A]); after that date the zkAPI service \
                 can claim it.",
                days(left)
            ),
        )),
        (Stage::LastWeek, Some(to)) if running => Some((
            false,
            format!(
                "zkAPI: {what} expires in {} ({on}): withdrawing it automatically to {to}…",
                days(left)
            ),
        )),
        (Stage::LastWeek, Some(to)) => Some((
            true,
            format!(
                "zkAPI: {what} expires in {} ({on}). Its automatic withdrawal to {to} needs \
                 zkAPI on: turn it on (F7 → [O]) to withdraw it now.",
                days(left)
            ),
        )),
        (Stage::LastWeek, None) => Some((
            true,
            format!(
                "zkAPI: {what} expires in {} ({on}). Withdraw it now (F7 → [W]) or the zkAPI \
                 service can claim it. No automatic withdrawal is set (F7 → [A]).",
                days(left)
            ),
        )),
        (Stage::Expired, _) => Some((
            true,
            format!(
                "zkAPI: {what} expired on {on}; the zkAPI service may now claim it. Try to \
                 withdraw it at once (F7 → [W])."
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPIRY: u64 = 1_798_761_600; // 2027-01-01 00:00 UTC

    fn rec(auto: Option<&str>) -> Record {
        Record {
            chain_id: 11_155_111,
            deployment_id: "dep-1".into(),
            note_id: 3,
            expiry_ts: EXPIRY,
            balance: 25_007_985,
            auto: auto.map(String::from),
        }
    }

    #[test]
    fn the_stages_follow_the_days_before_the_expiry() {
        assert_eq!(stage(EXPIRY - 30 * DAY, EXPIRY), Stage::Early);
        assert_eq!(stage(EXPIRY - 16 * DAY - 1, EXPIRY), Stage::Early);
        assert_eq!(stage(EXPIRY - 16 * DAY, EXPIRY), Stage::Remind);
        assert_eq!(stage(EXPIRY - 7 * DAY - 1, EXPIRY), Stage::Remind);
        assert_eq!(stage(EXPIRY - 7 * DAY, EXPIRY), Stage::LastWeek);
        assert_eq!(stage(EXPIRY - 1, EXPIRY), Stage::LastWeek);
        assert_eq!(stage(EXPIRY, EXPIRY), Stage::Expired);
        assert_eq!(days_left(EXPIRY - 7 * DAY, EXPIRY), 7);
        assert_eq!(days_left(EXPIRY - 1, EXPIRY), 1);
        assert_eq!(days_left(EXPIRY + 5, EXPIRY), 0);
    }

    #[test]
    fn dates_are_utc_calendar_days() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(EXPIRY), "2027-01-01");
        assert_eq!(date(EXPIRY - 1), "2026-12-31");
        assert_eq!(date(951_782_400), "2000-02-29");
    }

    #[test]
    fn the_notice_matches_the_stage_and_the_approval() {
        let to = "0x4fD955F245B89F0c09bDFb6C4a856fcC618B143A";
        assert_eq!(notice(&rec(None), EXPIRY - 20 * DAY, true), None);
        let (red, t) = notice(&rec(None), EXPIRY - 10 * DAY, true).unwrap();
        assert!(
            !red && t.contains("expires on 2027-01-01 (10 days)") && t.contains("[A]"),
            "{t}"
        );
        let (red, t) = notice(&rec(Some(to)), EXPIRY - 10 * DAY, true).unwrap();
        assert!(
            !red && t.contains("automatically to") && t.contains("from 2026-12-25"),
            "{t}"
        );
        let (red, t) = notice(&rec(None), EXPIRY - 3 * DAY, true).unwrap();
        assert!(
            red && t.contains("expires in 3 days") && t.contains("Withdraw it now"),
            "{t}"
        );
        let (red, t) = notice(&rec(Some(to)), EXPIRY - 3 * DAY, true).unwrap();
        assert!(!red && t.contains("withdrawing it automatically"), "{t}");
        let (red, t) = notice(&rec(Some(to)), EXPIRY - 3 * DAY, false).unwrap();
        assert!(red && t.contains("[O]"), "{t}");
        let (red, t) = notice(&rec(Some(to)), EXPIRY + DAY, true).unwrap();
        assert!(red && t.contains("expired on"), "{t}");
    }

    #[test]
    fn an_approval_belongs_to_one_note_of_one_deployment() {
        let saved = rec(Some("0x4fD955F245B89F0c09bDFb6C4a856fcC618B143A"));
        let note = |id| NoteExpiry {
            note_id: id,
            balance: 1,
            expiry_ts: EXPIRY,
        };
        let same = observe(Some(&saved), saved.chain_id, "dep-1", Some(&note(3))).unwrap();
        assert_eq!(same.auto, saved.auto);
        assert_eq!(same.balance, 1);
        assert_eq!(
            observe(Some(&saved), saved.chain_id, "dep-1", Some(&note(4)))
                .unwrap()
                .auto,
            None
        );
        assert_eq!(
            observe(Some(&saved), saved.chain_id, "dep-2", Some(&note(3)))
                .unwrap()
                .auto,
            None
        );
        assert_eq!(
            observe(Some(&saved), 1, "dep-1", Some(&note(3)))
                .unwrap()
                .auto,
            None
        );
        assert_eq!(observe(Some(&saved), saved.chain_id, "dep-1", None), None);
    }

    #[test]
    fn the_record_round_trips_and_rejects_a_bad_destination() {
        let r = rec(Some("0x4fD955F245B89F0c09bDFb6C4a856fcC618B143A"));
        assert_eq!(Record::from_json(&r.to_json()), Some(r.clone()));
        let mut v = r.to_json();
        v["auto_destination"] = "savings".into();
        assert_eq!(Record::from_json(&v), None);
        v["auto_destination"] = Value::Null;
        assert_eq!(Record::from_json(&v).unwrap().auto, None);
    }

    #[test]
    fn only_the_anvil_clock_can_be_shifted() {
        // SAFETY: the only test that sets it.
        unsafe { std::env::set_var(TEST_CLOCK_ENV, "23") };
        let real = now_secs(11_155_111);
        let shifted = now_secs(ANVIL);
        unsafe { std::env::remove_var(TEST_CLOCK_ENV) };
        assert!(shifted >= real + 23 * DAY && shifted <= real + 23 * DAY + 5);
    }
}
