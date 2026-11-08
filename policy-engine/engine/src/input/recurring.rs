//! `intent: "recurring"`: `pay`'s lists plus a schedule per payee. Parsed only (I10).

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::types::{Every, RecurringPayment, RecurringRequest};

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
}

pub fn parse(json: &str) -> Result<RecurringRequest> {
    let raw: Raw = serde_json::from_str(json)?;
    let payer = super::name(&raw.payer).context("payer")?;
    let lens = [
        ("starts", raw.starts.len()),
        ("every", raw.every.len()),
        ("counts", raw.counts.len()),
        ("caps", raw.caps.len()),
    ];
    let mut payments = Vec::new();
    for (i, p) in super::payments(&raw.payees, &raw.amounts, &lens)?
        .into_iter()
        .enumerate()
    {
        let every = match raw.every[i].as_str() {
            "day" => Every::Day,
            "week" => Every::Week,
            "month" => Every::Month,
            other => bail!("every[{i}]: {other:?} must be \"day\", \"week\" or \"month\""),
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
    Ok(RecurringRequest { payer, payments })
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
    fn schedule_fields() {
        let rec_capped = |every: &str, counts: &str, starts: &str, caps: &str| {
            crate::input::parse(&format!(
                r#"{{"intent":"recurring","payer":"s","payees":["a"],"amounts":["1"],"starts":{starts},"every":{every},"counts":{counts},"caps":{caps}}}"#
            ))
            .map_err(|e| format!("{e:#}"))
        };
        let rec =
            |every: &str, counts: &str, starts: &str| rec_capped(every, counts, starts, r#"["1"]"#);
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
