//! f020202. `mandates.json`: standing payment instructions, and their schedule.
//!
//! ```json
//! { "payer": "savings",
//!   "mandates": [
//!     { "id": "rent", "payee": "alice", "amount": "0.1",
//!       "start": "2026-12-01", "every": "monthly", "cycles": 12 } ] }
//! ```
//!
//! Dates are whole UTC days. A cycle is one due date of one mandate.

use std::collections::HashSet;
use std::path::Path;

use alloy_primitives::U256;
use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::input;
use crate::types::{PayeeRef, RecurringRequest, Request};

/// Upper bounds that keep a typo (or an LLM) from planning millions of payments.
pub const MAX_MANDATES: usize = 2_000;
pub const MAX_CYCLES: u32 = 1_000;
pub const MAX_PAYMENTS: usize = 20_000;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    payer: String,
    mandates: Vec<RawMandate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMandate {
    id: String,
    payee: String,
    amount: String,
    start: String,
    every: String,
    cycles: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MandateFile {
    pub payer: String,
    pub mandates: Vec<Mandate>,
    /// Built from a `recurring` request (the pipeline's output), not a hand-written
    /// `mandates.json`. Only these must not start in the past (I19, D43).
    pub from_request: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mandate {
    pub id: String,
    pub payee: PayeeRef,
    pub amount_wei: U256,
    /// Days since 1970-01-01 (UTC).
    pub start: i64,
    pub every: Every,
    pub cycles: u32,
    /// The most one payment of this mandate may be (`caps[i]` of a `recurring` request,
    /// D31). `None` for a hand-written `mandates.json`.
    pub cap_wei: Option<U256>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Every {
    Days(u32),
    /// Same day of the month as `start`, clamped to the month's last day (31 Jan -> 28 Feb -> 31 Mar).
    Monthly,
}

impl Mandate {
    /// Due day of cycle `n` (0-based).
    pub fn due(&self, n: u32) -> i64 {
        match self.every {
            Every::Days(d) => self.start + i64::from(n) * i64::from(d),
            Every::Monthly => {
                let (y, m, d) = civil(self.start);
                let months = i64::from(m) - 1 + i64::from(n);
                let y = y + months.div_euclid(12);
                let m = (months.rem_euclid(12) + 1) as u32;
                days(y, m, d.min(month_len(y, m)))
            }
        }
    }

    /// Identity of a mandate's schedule. Progress recorded against one fingerprint is
    /// refused for a mandate whose payee, amount, start or interval changed under the same id.
    /// The cycle count is left out so a mandate can be extended (or shortened down to what
    /// was already paid).
    pub fn fingerprint(&self) -> String {
        let payee = match &self.payee {
            PayeeRef::Name(n) => format!("name:{n}"),
            PayeeRef::Address(a) => format!("addr:{a}"),
        };
        let every = match self.every {
            Every::Days(d) => format!("{d}d"),
            Every::Monthly => "monthly".to_string(),
        };
        let base = format!(
            "{payee}|{}|{}|{every}",
            self.amount_wei,
            fmt_day(self.start)
        );
        // A cap is part of the schedule: raising it under the same id is refused like any
        // other change. Mandates without one keep their old fingerprint.
        match self.cap_wei {
            Some(cap) => format!("{base}|cap:{cap}"),
            None => base,
        }
    }
}

pub fn load(path: &Path) -> Result<MandateFile> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse(&text).with_context(|| format!("invalid {}", path.display()))
}

/// A `mandates.json`, or a pipeline output with `intent: "recurring"`
/// (`docs/PIPELINE-OUTPUT.md`), which `input::parse` validates first.
pub fn parse(json: &str) -> Result<MandateFile> {
    let has_intent = serde_json::from_str::<serde_json::Value>(json)
        .ok()
        .is_some_and(|v| v.get("intent").is_some());
    if has_intent {
        return match input::parse(json)? {
            Request::Recurring(r) => from_recurring(&r),
            Request::Pay(_) => {
                bail!(
                    "this is a one-off `pay` request: run it with `policy-engine run`, not `batch`"
                )
            }
        };
    }
    parse_mandates(json)
}

/// Each list entry of a `recurring` request becomes a mandate. The request has no ids, so
/// one is derived from the payee (payees are unique per request): a name with spaces as
/// `_`, or `addr-` plus the address's first 8 and last 4 hex digits. Progress is keyed by
/// that id, and the fingerprint still refuses a changed schedule under it.
pub fn from_recurring(r: &RecurringRequest) -> Result<MandateFile> {
    let mut seen = HashSet::new();
    let mut mandates = Vec::with_capacity(r.payments.len());
    for (i, p) in r.payments.iter().enumerate() {
        let id = match &p.payee {
            PayeeRef::Name(n) => n.replace(' ', "_"),
            PayeeRef::Address(a) => {
                let h = alloy_primitives::hex::encode(a.as_slice());
                format!("addr-{}{}", &h[..8], &h[36..])
            }
        };
        if !seen.insert(id.clone()) {
            bail!("payees[{i}]: derived mandate id {id:?} is not unique");
        }
        if p.count > MAX_CYCLES {
            bail!("counts[{i}]: at most {MAX_CYCLES} payments per payee");
        }
        mandates.push(Mandate {
            id,
            payee: p.payee.clone(),
            amount_wei: p.amount_wei,
            start: parse_day(&p.start).with_context(|| format!("starts[{i}]"))?,
            every: match p.every {
                crate::types::Every::Day => Every::Days(1),
                crate::types::Every::Week => Every::Days(7),
                crate::types::Every::Month => Every::Monthly,
            },
            cycles: p.count,
            cap_wei: Some(p.cap_wei),
        });
    }
    Ok(MandateFile {
        payer: r.payer.clone(),
        mandates,
        from_request: true,
    })
}

fn parse_mandates(json: &str) -> Result<MandateFile> {
    let raw: RawFile = serde_json::from_str(json)?;
    let payer = input::name(&raw.payer).context("payer")?;
    if raw.mandates.is_empty() {
        bail!("no mandates listed");
    }
    if raw.mandates.len() > MAX_MANDATES {
        bail!("at most {MAX_MANDATES} mandates per file");
    }
    let mut seen = HashSet::new();
    let mut mandates = Vec::with_capacity(raw.mandates.len());
    let mut payments = 0usize;
    for r in raw.mandates {
        let id = mandate_id(&r.id)?;
        if !seen.insert(id.clone()) {
            bail!("mandate id {id:?} is listed twice");
        }
        let ctx = || format!("mandate {id:?}");
        if r.cycles == 0 || r.cycles > MAX_CYCLES {
            bail!("{}: cycles must be 1-{MAX_CYCLES}", ctx());
        }
        payments += r.cycles as usize;
        mandates.push(Mandate {
            payee: input::payee(&r.payee).with_context(|| format!("{}: payee", ctx()))?,
            amount_wei: input::eth(&r.amount).with_context(|| format!("{}: amount", ctx()))?,
            start: parse_day(&r.start).with_context(|| format!("{}: start", ctx()))?,
            every: parse_every(&r.every).with_context(|| format!("{}: every", ctx()))?,
            cycles: r.cycles,
            cap_wei: None,
            id,
        });
    }
    if payments > MAX_PAYMENTS {
        bail!("{payments} payments in total; at most {MAX_PAYMENTS} per file");
    }
    Ok(MandateFile {
        payer,
        mandates,
        from_request: false,
    })
}

/// `[a-z0-9_-]`, 1..=32 characters.
fn mandate_id(s: &str) -> Result<String> {
    let id = s.trim();
    if id.is_empty()
        || id.len() > 32
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
    {
        bail!("mandate id {s:?} must be 1-32 characters of a-z, 0-9, _ and -");
    }
    Ok(id.to_string())
}

pub fn parse_every(s: &str) -> Result<Every> {
    let s = s.trim().to_ascii_lowercase();
    let every = match s.as_str() {
        "daily" => Every::Days(1),
        "weekly" => Every::Days(7),
        "monthly" => Every::Monthly,
        other => {
            let n = other
                .strip_suffix('d')
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|n| (1..=366).contains(n));
            match n {
                Some(n) => Every::Days(n),
                None => {
                    bail!("{s:?}: use daily, weekly, monthly or a number of days like 14d (1-366)")
                }
            }
        }
    };
    Ok(every)
}

/// `YYYY-MM-DD` (UTC), years 2000-2199.
pub fn parse_day(s: &str) -> Result<i64> {
    let s = s.trim();
    let parts: Vec<&str> = s.split('-').collect();
    let ok = parts.len() == 3
        && parts[0].len() == 4
        && parts[1].len() == 2
        && parts[2].len() == 2
        && parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit()));
    if !ok {
        bail!("{s:?} is not a date like 2026-12-01");
    }
    let (y, m, d): (i64, u32, u32) = (parts[0].parse()?, parts[1].parse()?, parts[2].parse()?);
    if !(2000..=2199).contains(&y) || !(1..=12).contains(&m) || d == 0 || d > month_len(y, m) {
        bail!("{s:?} is not a real date");
    }
    Ok(days(y, m, d))
}

pub fn fmt_day(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn today() -> i64 {
    (crate::store::now() / 86_400) as i64
}

fn leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

fn month_len(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if leap(y) => 29,
        _ => 28,
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (H. Hinnant's algorithm).
fn days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(every: &str, start: &str, cycles: u32) -> String {
        format!(
            r#"{{"payer":"savings","mandates":[{{"id":"m","payee":"alice","amount":"0.1","start":"{start}","every":"{every}","cycles":{cycles}}}]}}"#
        )
    }

    #[test]
    fn dates_round_trip() {
        for s in ["2000-01-01", "2024-02-29", "2026-12-31", "2199-12-31"] {
            assert_eq!(fmt_day(parse_day(s).unwrap()), s);
        }
        assert_eq!(parse_day("1970-01-01").ok(), None); // out of range on purpose
        assert_eq!(days(1970, 1, 1), 0);
        for bad in [
            "2026-02-29",
            "2026-13-01",
            "2026-1-01",
            "26-01-01",
            "2026-04-31",
            "",
        ] {
            assert!(parse_day(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn monthly_clamps_to_month_end_and_recovers() {
        let f = parse(&one("monthly", "2026-01-31", 4)).unwrap();
        let m = &f.mandates[0];
        let dues: Vec<String> = (0..4).map(|n| fmt_day(m.due(n))).collect();
        assert_eq!(
            dues,
            ["2026-01-31", "2026-02-28", "2026-03-31", "2026-04-30"]
        );
        let f = parse(&one("monthly", "2027-11-30", 4)).unwrap();
        let dues: Vec<String> = (0..4).map(|n| fmt_day(f.mandates[0].due(n))).collect();
        assert_eq!(
            dues,
            ["2027-11-30", "2027-12-30", "2028-01-30", "2028-02-29"]
        );
    }

    #[test]
    fn day_intervals() {
        assert_eq!(parse_every("weekly").unwrap(), Every::Days(7));
        assert_eq!(parse_every("14d").unwrap(), Every::Days(14));
        for bad in ["0d", "367d", "fortnightly", "-1d", "1.5d", ""] {
            assert!(parse_every(bad).is_err(), "{bad:?}");
        }
        let f = parse(&one("14d", "2026-12-01", 3)).unwrap();
        assert_eq!(fmt_day(f.mandates[0].due(2)), "2026-12-29");
    }

    #[test]
    fn rejects_bad_files() {
        let dup = r#"{"payer":"savings","mandates":[
            {"id":"a","payee":"alice","amount":"1","start":"2026-12-01","every":"daily","cycles":1},
            {"id":"a","payee":"bob","amount":"1","start":"2026-12-01","every":"daily","cycles":1}]}"#;
        assert!(parse(dup).is_err());
        assert!(parse(r#"{"payer":"savings","mandates":[]}"#).is_err());
        assert!(parse(&one("daily", "2026-12-01", 0)).is_err());
        assert!(parse(&one("daily", "2026-12-01", MAX_CYCLES + 1)).is_err());
        let extra = one("daily", "2026-12-01", 1).replace("\"cycles\"", "\"x\":1,\"cycles\"");
        assert!(parse(&extra).is_err(), "unknown fields are rejected");
        let ens = one("daily", "2026-12-01", 1).replace("alice", "alice.eth");
        assert!(parse(&ens).is_err());
        let bad_id = one("daily", "2026-12-01", 1).replace("\"m\"", "\"Rent!\"");
        assert!(parse(&bad_id).is_err());
    }

    #[test]
    fn recurring_intent_becomes_mandates() {
        let f = parse(
            r#"{"intent":"recurring","payer":"savings",
                "payees":["alice smith","0x00000000000000000000000000000000000000ab"],
                "amounts":["0.1","0.25"],"starts":["2026-12-01","2026-12-15"],
                "every":["week","month"],"counts":[4,6],"caps":["0.1","0.3"]}"#,
        )
        .unwrap();
        assert_eq!(f.payer, "savings");
        assert!(f.from_request, "the I19 start check applies");
        assert!(!parse(&one("daily", "2026-12-01", 1)).unwrap().from_request);
        let ids: Vec<&str> = f.mandates.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["alice_smith", "addr-0000000000ab"]);
        assert_eq!(f.mandates[0].every, Every::Days(7));
        assert_eq!(f.mandates[1].every, Every::Monthly);
        assert_eq!((f.mandates[0].cycles, f.mandates[1].cycles), (4, 6));
        assert_eq!(fmt_day(f.mandates[1].due(1)), "2027-01-15");
        assert_eq!(f.mandates[1].cap_wei, Some(input::eth("0.3").unwrap()));
        let mut raised = f.mandates[1].clone();
        raised.cap_wei = Some(input::eth("0.4").unwrap());
        assert_ne!(raised.fingerprint(), f.mandates[1].fingerprint());
        // The pipeline's own rules still apply: unequal lists, a repeated payee, a pay request.
        let bad = r#"{"intent":"recurring","payer":"savings","payees":["alice"],"amounts":["1","2"],
            "starts":["2026-12-01"],"every":["week"],"counts":[1],"caps":["1"]}"#;
        assert!(parse(bad).is_err());
        let pay = r#"{"intent":"pay","payer":"savings","payees":["alice"],"amounts":["1"]}"#;
        assert!(
            parse(pay)
                .unwrap_err()
                .to_string()
                .contains("policy-engine run")
        );
    }

    #[test]
    fn fingerprint_ignores_cycle_count_only() {
        let a = parse(&one("monthly", "2026-12-01", 3)).unwrap().mandates[0].fingerprint();
        let b = parse(&one("monthly", "2026-12-01", 9)).unwrap().mandates[0].fingerprint();
        let c = parse(&one("monthly", "2026-12-02", 3)).unwrap().mandates[0].fingerprint();
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
