//! `intent: "recurring"`: `pay`'s lists plus a schedule per payee. Parsed only (I10).

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::types::{Declared, Every, RecurringMethod, RecurringPayment, RecurringRequest, Request};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[allow(dead_code)] // read by the envelope; declared so deny_unknown_fields accepts it
    intent: String,
    payer: String,
    payees: Vec<String>,
    amounts: Vec<String>,
    starts: Vec<String>,
    every: Vec<String>,
    counts: Vec<u32>,
    caps: Vec<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    deposit_cycles: Option<u32>,
    #[serde(default)]
    align_days: Option<u8>,
    #[serde(default)]
    skip_missed: Option<bool>,
    #[serde(default)]
    tags: Option<Vec<Option<String>>>,
    #[serde(default)]
    assets: Option<Vec<String>>,
}

/// The most days early a cycle may be paid (RecurringPayer's `MAX_ALIGN_DAYS`, the CLI's).
pub const MAX_ALIGN_DAYS: u8 = 31;

pub fn parse(json: &str) -> Result<Request> {
    let raw: Raw = serde_json::from_str(json)?;
    let payer = super::name(&raw.payer).context("payer")?;
    let n = raw.payees.len();
    let tags = raw.tags.clone().unwrap_or_else(|| vec![None; n]);
    let assets = raw.assets.clone().unwrap_or_else(|| vec!["ETH".into(); n]);
    let lens = [
        ("starts", raw.starts.len()),
        ("every", raw.every.len()),
        ("counts", raw.counts.len()),
        ("caps", raw.caps.len()),
        ("tags", tags.len()),
        ("assets", assets.len()),
    ];
    let mut payments = Vec::new();
    for (i, p) in super::payments(&raw.payees, &raw.amounts, &lens, None)?
        .into_iter()
        .enumerate()
    {
        let every = match raw.every[i].as_str() {
            "day" => Every::Day,
            "week" => Every::Week,
            "month" => Every::Month,
            other => {
                let (digits, unit) = other.split_at(other.len().saturating_sub(1));
                let n = digits.parse::<u32>().unwrap_or(0);
                match (n, unit) {
                    (1..=36_500, "d") => Every::Days(n),
                    (1..=1_200, "m") => Every::Months(n),
                    _ => {
                        bail!("every[{i}]: use day, week, month, Nd or Nm with a positive interval")
                    }
                }
            }
        };
        if raw.counts[i] == 0 {
            bail!("counts[{i}]: must be at least 1");
        }
        let cap_wei = super::eth(&raw.caps[i]).with_context(|| format!("caps[{i}]"))?;
        if p.amount_wei > cap_wei {
            bail!(
                "amounts[{i}] is {} ETH, above caps[{i}] of {} ETH",
                super::fmt_eth(p.amount_wei),
                super::fmt_eth(cap_wei)
            );
        }
        payments.push(RecurringPayment {
            payee: p.payee,
            amount_wei: p.amount_wei,
            start: date(&raw.starts[i]).with_context(|| format!("starts[{i}]"))?,
            every,
            count: raw.counts[i],
            cap_wei,
        });
    }
    let method = match raw.method.as_deref() {
        None | Some("7702") => RecurringMethod::Eip7702,
        Some("batch_payer") => RecurringMethod::BatchPayer,
        Some(other) => bail!("method: {other:?} must be \"7702\" or \"batch_payer\""),
    };
    if method == RecurringMethod::Eip7702
        && (raw.deposit_cycles.is_some() || raw.align_days.is_some() || raw.skip_missed.is_some())
    {
        bail!(
            "deposit_cycles, align_days and skip_missed need method \"batch_payer\"; with \"7702\" each payee collects"
        );
    }
    if raw.deposit_cycles == Some(0) {
        bail!("deposit_cycles: must be at least 1");
    }
    let align_days = raw.align_days.unwrap_or(0);
    if align_days > MAX_ALIGN_DAYS {
        bail!("align_days: {align_days} is above {MAX_ALIGN_DAYS}");
    }
    // Recurring payments stay in ETH: their contracts move ETH only (D136).
    if let Some(asset) = super::non_eth(&assets)? {
        return Ok(Request::Declared(Declared::RecurringAsset { asset }));
    }
    if super::tags(&tags)?.iter().any(Option::is_some) {
        return Ok(Request::Declared(Declared::RecurringTags));
    }
    Ok(Request::Recurring(RecurringRequest {
        payer,
        payments,
        method,
        deposit_cycles: raw.deposit_cycles,
        align_days,
        skip_missed: raw.skip_missed.unwrap_or(false),
    }))
}

/// A real calendar date written exactly `YYYY-MM-DD`.
fn date(s: &str) -> Result<String> {
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(u8::is_ascii_digit);
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !digits(0..4)
        || !digits(5..7)
        || !digits(8..10)
    {
        bail!("{s:?} is not a YYYY-MM-DD date");
    }
    let (y, m, d): (u32, u32, u32) = (s[..4].parse()?, s[5..7].parse()?, s[8..].parse()?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => bail!("{s:?} has no month {m}"),
    };
    if d == 0 || d > days {
        bail!("{s:?} is not a day in that month");
    }
    Ok(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Request;

    #[test]
    fn dates() {
        for ok in ["2026-12-01", "2028-02-29", "2000-02-29"] {
            assert!(date(ok).is_ok(), "{ok}");
        }
        for bad in [
            "2026-02-29",
            "1900-02-29",
            "2026-13-01",
            "2026-04-31",
            "2026-1-01",
            "2026/12/01",
            "",
            "2026-12-01T00:00",
        ] {
            assert!(date(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn method_and_its_knobs() {
        let rec = |extra: &str| {
            crate::input::parse(&format!(
                r#"{{"intent":"recurring","requested_at":1,"payer":"s","payees":["a"],"amounts":["1"],"starts":["2026-12-15"],"every":["week"],"counts":[4],"caps":["1"]{extra}}}"#
            ))
            .map_err(|e| format!("{e:#}"))
        };
        let Request::Recurring(r) = rec("").unwrap() else {
            panic!("not recurring")
        };
        assert_eq!(
            (r.method, r.deposit_cycles, r.align_days, r.skip_missed),
            (RecurringMethod::Eip7702, None, 0, false)
        );
        let Request::Recurring(r) =
            rec(r#","method":"batch_payer","deposit_cycles":2,"align_days":3,"skip_missed":true"#)
                .unwrap()
        else {
            panic!("not recurring")
        };
        assert_eq!(
            (r.method, r.deposit_cycles, r.align_days, r.skip_missed),
            (RecurringMethod::BatchPayer, Some(2), 3, true)
        );
        assert!(
            rec(r#","method":"7702","align_days":1"#)
                .unwrap_err()
                .contains("batch_payer")
        );
        assert!(rec(r#","method":"hub""#).unwrap_err().contains("method"));
        assert!(rec(r#","method":"batch_payer","align_days":32"#).is_err());
        assert!(rec(r#","method":"batch_payer","deposit_cycles":0"#).is_err());
    }

    #[test]
    fn schedule_fields() {
        let rec_capped = |every: &str, counts: &str, starts: &str, caps: &str| {
            crate::input::parse(&format!(
                r#"{{"intent":"recurring","requested_at":1,"payer":"s","payees":["a"],"amounts":["1"],"starts":{starts},"every":{every},"counts":{counts},"caps":{caps}}}"#
            ))
            .map_err(|e| format!("{e:#}"))
        };
        let rec =
            |every: &str, counts: &str, starts: &str| rec_capped(every, counts, starts, r#"["1"]"#);
        assert!(matches!(
            rec(r#"["3d"]"#, "[10]", r#"["2026-12-15"]"#),
            Ok(Request::Recurring(_))
        ));
        assert!(matches!(
            rec(r#"["2m"]"#, "[5]", r#"["2026-12-15"]"#),
            Ok(Request::Recurring(_))
        ));
        assert!(rec(r#"["0m"]"#, "[5]", r#"["2026-12-15"]"#).is_err());
        let Request::Recurring(r) = rec(r#"["month"]"#, "[6]", r#"["2026-12-15"]"#).unwrap() else {
            panic!("not recurring")
        };
        assert_eq!(
            (r.payments[0].every, r.payments[0].count),
            (Every::Month, 6)
        );
        assert!(
            rec(r#"["fortnight"]"#, "[1]", r#"["2026-12-15"]"#)
                .unwrap_err()
                .contains("every[0]")
        );
        assert!(rec(r#"["Week"]"#, "[1]", r#"["2026-12-15"]"#).is_err());
        assert!(
            rec(r#"["week"]"#, "[0]", r#"["2026-12-15"]"#)
                .unwrap_err()
                .contains("counts[0]")
        );
        for bad_count in ["[4.0]", r#"["4"]"#, "[-1]"] {
            assert!(
                rec(r#"["week"]"#, bad_count, r#"["2026-12-15"]"#).is_err(),
                "{bad_count}"
            );
        }
        assert!(
            rec(r#"["week"]"#, "[1]", r#"["2026-02-30"]"#)
                .unwrap_err()
                .contains("starts[0]")
        );
        assert!(
            rec(r#"["week","day"]"#, "[1]", r#"["2026-12-15"]"#)
                .unwrap_err()
                .contains("every has 2")
        );
        // the cap is per payment: equal is fine, one wei over is not
        let Request::Recurring(r) =
            rec_capped(r#"["week"]"#, "[1]", r#"["2026-12-15"]"#, r#"["1.5"]"#).unwrap()
        else {
            panic!("not recurring")
        };
        assert_eq!(r.payments[0].cap_wei, crate::input::eth("1.5").unwrap());
        assert!(
            rec_capped(
                r#"["week"]"#,
                "[1]",
                r#"["2026-12-15"]"#,
                r#"["0.999999999999999999"]"#
            )
            .unwrap_err()
            .contains("above caps[0]")
        );
        for bad in ["[]", r#"["0"]"#, "[1]", r#"["x"]"#] {
            assert!(
                rec_capped(r#"["week"]"#, "[1]", r#"["2026-12-15"]"#, bad).is_err(),
                "{bad}"
            );
        }
    }
}
